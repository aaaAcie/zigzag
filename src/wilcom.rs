//! Export the current PES stitch plan to EMB through Wilcom.

use crate::design::Design;
use crate::formats::{ExportOptions, Op, pes, stream_bounds};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const ENDPOINT: &str = "https://public.ewa.wilcomapps.com/api/newDesign";
const SOURCE: &str = "zigzag.pes";
const RESULT: &str = "zigzag.emb";
// PES coordinates and the Wilcom e4.2H minimum are in tenths of a millimeter.
const LOCAL_MIN_STITCH: f64 = 3.0;

/// A snapshot of the current plan, ready to export on a worker thread.
pub struct EmbExport {
    path: PathBuf,
    backend: Backend,
}

enum Backend {
    Local { bridge: LocalBridge, pes: Vec<u8> },
    Cloud(CloudRequest),
}

struct LocalBridge {
    host: String,
    user: String,
    socket: Option<PathBuf>,
    identity: Option<PathBuf>,
    python: PathBuf,
}

fn default_python() -> PathBuf {
    "python3".into()
}

fn local_config_path() -> Option<PathBuf> {
    let var = |key| {
        std::env::var_os(key)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    let config = if cfg!(target_os = "macos") {
        var("HOME")?.join("Library/Application Support/ZigZag")
    } else if let Some(xdg) = var("XDG_CONFIG_HOME") {
        xdg.join("zigzag")
    } else if cfg!(windows) {
        var("APPDATA")
            .or_else(|| Some(var("USERPROFILE")?.join("AppData/Roaming")))?
            .join("ZigZag")
    } else {
        var("HOME")?.join(".config/zigzag")
    };
    Some(config.join("wilcom.json"))
}

struct CloudRequest {
    recipe: String,
    app_id: String,
    app_key: String,
}

impl EmbExport {
    pub fn new(design: &Design, options: &ExportOptions, path: &Path) -> Result<Self> {
        ensure!(
            path.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("emb")),
            "the EMB output path must end in .emb"
        );
        let local = LocalBridge::configured()?;
        let mut options = *options;
        if local.is_some() {
            options.min_stitch = options.min_stitch.max(LOCAL_MIN_STITCH);
        }

        let commands = pes::stream_with(design, &options);
        ensure!(
            commands.iter().any(|cmd| cmd.op == Op::Stitch),
            "the design has no stitches to export"
        );
        let threads: Vec<_> = design.blocks.iter().map(|block| block.color).collect();
        let pes = pes::pes_from_stream(&design.name, &commands, &threads);
        let backend = match local {
            Some(bridge) => Backend::Local { bridge, pes },
            None => {
                let bounds = stream_bounds(&commands);
                Backend::Cloud(CloudRequest::new(&pes, bounds.width(), bounds.height())?)
            }
        };
        Ok(Self {
            path: path.to_owned(),
            backend,
        })
    }

    pub fn run(self) -> Result<()> {
        match self.backend {
            Backend::Local { bridge, pes } => bridge.run(&pes, &self.path),
            Backend::Cloud(request) => request.run(&self.path),
        }
    }
}

impl LocalBridge {
    fn configured() -> Result<Option<Self>> {
        let host = std::env::var_os("WILCOM_SSH_HOST");
        let user = std::env::var_os("WILCOM_SSH_USER");
        if host.is_some() || user.is_some() {
            let value = |var: Option<std::ffi::OsString>| {
                var.and_then(|value| value.into_string().ok())
                    .unwrap_or_default()
            };
            let bridge = Self {
                host: value(host),
                user: value(user),
                socket: std::env::var_os("WILCOM_SSH_SOCKET").map(PathBuf::from),
                identity: std::env::var_os("WILCOM_SSH_IDENTITY").map(PathBuf::from),
                python: std::env::var_os("WILCOM_PYTHON")
                    .map(PathBuf::from)
                    .unwrap_or_else(default_python),
            };
            ensure!(
                !bridge.host.trim().is_empty() && !bridge.user.trim().is_empty(),
                "set both WILCOM_SSH_HOST and WILCOM_SSH_USER to use local Wilcom export"
            );
            return Ok(Some(bridge));
        }
        let Some(path) = local_config_path() else {
            return Ok(None);
        };
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error).with_context(|| format!("reading {}", path.display())),
        };
        let mut settings: std::collections::HashMap<String, String> =
            serde_json::from_slice(&bytes)
                .with_context(|| format!("reading Wilcom settings from {}", path.display()))?;
        let bridge = Self {
            host: settings.remove("host").unwrap_or_default(),
            user: settings.remove("user").unwrap_or_default(),
            socket: settings.remove("socket").map(PathBuf::from),
            identity: settings.remove("identity").map(PathBuf::from),
            python: settings
                .remove("python")
                .map(PathBuf::from)
                .unwrap_or_else(default_python),
        };
        ensure!(
            !bridge.host.trim().is_empty() && !bridge.user.trim().is_empty(),
            "set host and user in {} to use local Wilcom export",
            path.display()
        );
        Ok(Some(bridge))
    }

    fn run(self, pes: &[u8], path: &Path) -> Result<()> {
        let temp = tempfile::tempdir().context("preparing the local Wilcom bridge")?;
        let script = temp.path().join("wilcom-local-emb.py");
        let worker = temp.path().join("wilcom-e42h.ps1");
        let source = temp.path().join(SOURCE);
        std::fs::write(&script, include_bytes!("../tools/wilcom-local-emb.py"))?;
        std::fs::write(worker, include_bytes!("../tools/wilcom-e42h.ps1"))?;
        std::fs::write(&source, pes)?;

        let mut command = Command::new(&self.python);
        command
            .arg(script)
            .arg(source)
            .arg(std::path::absolute(path)?)
            .arg(format!("--host={}", self.host))
            .arg(format!("--user={}", self.user))
            .env_remove("WILCOM_APP_ID")
            .env_remove("WILCOM_APP_KEY");
        if let Some(identity) = self.identity {
            command.arg("--identity").arg(identity);
        } else if let Some(socket) = self.socket {
            command.arg("--socket").arg(socket);
        }
        let result = command.output().with_context(|| {
            format!(
                "starting {:?} for local Wilcom export (WILCOM_PYTHON)",
                self.python
            )
        })?;
        ensure!(
            result.status.success(),
            "local Wilcom export failed ({}): {}",
            result.status,
            String::from_utf8_lossy(&result.stderr).trim()
        );
        Ok(())
    }
}

impl CloudRequest {
    fn new(pes: &[u8], width: f64, height: f64) -> Result<Self> {
        let app_id = std::env::var("WILCOM_APP_ID").unwrap_or_default();
        let app_key = std::env::var("WILCOM_APP_KEY").unwrap_or_default();
        ensure!(
            !app_id.trim().is_empty() && !app_key.trim().is_empty(),
            "set WILCOM_APP_ID and WILCOM_APP_KEY for the Wilcom Embroidery Web API or configure local Wilcom export in wilcom.json"
        );
        // The recipe positions the decoration from the location's top left.
        // Leave room for quantization and single-axis designs.
        let width = (width / 10.0).ceil() + 2.0;
        let height = (height / 10.0).ceil() + 2.0;
        let version = std::env::var("WILCOM_EMB_VERSION").unwrap_or_default();
        let version = version
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('"', "&quot;");
        let recipe = format!(
            r#"<xml><recipe><location width="{width}" height="{height}"/>
            <decorations><design file="{SOURCE}"><transform scale="1" mirror="none" rotation="0" dx="1" dy="1"/></design></decorations>
            <output design_file="{RESULT}" design_version="{version}"/></recipe>
            <files><file filename="{SOURCE}" filecontents="{}"/></files></xml>"#,
            STANDARD.encode(pes)
        );
        Ok(Self {
            recipe,
            app_id,
            app_key,
        })
    }

    fn run(self, path: &Path) -> Result<()> {
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut file = tempfile::NamedTempFile::new_in(parent)
            .with_context(|| format!("preparing {}", path.display()))?;
        let body = form(&[
            ("appId", &self.app_id),
            ("appKey", &self.app_key),
            ("requestXml", &self.recipe),
        ]);
        ensure!(
            body.len() < 20_000_000,
            "the request exceeds Wilcom's 20 MB limit"
        );
        let response = post(&body)?;
        let (xml, status) = response
            .rsplit_once('\n')
            .context("missing Wilcom HTTP status")?;
        let emb = self.read_emb(xml, status)?;
        file.write_all(&emb)?;
        file.persist(path)
            .with_context(|| format!("saving {}", path.display()))?;
        Ok(())
    }

    fn read_emb(&self, xml: &str, status: &str) -> Result<Vec<u8>> {
        let parsed = roxmltree::Document::parse(xml.trim());
        if let Some(error) = parsed.as_ref().ok().and_then(|doc| {
            doc.descendants()
                .find(|node| node.has_tag_name("error_info"))
        }) {
            let code = error.attribute("errorcode").unwrap_or("unknown");
            let message = error.attribute("message").unwrap_or("request failed");
            let summary = format!("Wilcom API error {code} (HTTP {status}): {message}")
                .replace(&self.app_key, "[redacted]")
                .replace(&self.app_id, "[redacted]");
            bail!("{summary}");
        }
        ensure!(status == "200", "Wilcom API returned HTTP {status}");
        let parsed = parsed.context("Wilcom response was not valid XML")?;
        let root = parsed.root_element();
        ensure!(root.has_tag_name("xml"), "unexpected Wilcom response");
        let contents = root
            .children()
            .find(|node| node.has_tag_name("files"))
            .and_then(|files| {
                files.children().find(|node| {
                    node.has_tag_name("file")
                        && node
                            .attribute("filename")
                            .is_some_and(|name| name.eq_ignore_ascii_case(RESULT))
                })
            })
            .and_then(|file| file.attribute("filecontents"))
            .context("Wilcom did not return the requested EMB file")?;
        let encoded: String = contents.split_ascii_whitespace().collect();
        let emb = STANDARD
            .decode(encoded)
            .context("invalid EMB data from Wilcom")?;
        ensure!(!emb.is_empty(), "Wilcom returned an empty EMB file");
        Ok(emb)
    }
}

fn form(fields: &[(&str, &str)]) -> String {
    let mut body = String::new();
    for (name, value) in fields {
        if !body.is_empty() {
            body.push('&');
        }
        body.push_str(name);
        body.push('=');
        for byte in value.bytes() {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
                body.push(char::from(byte));
            } else {
                write!(body, "%{byte:02X}").expect("writing to String");
            }
        }
    }
    body
}

fn post(body: &str) -> Result<String> {
    // Feed the form through stdin so credentials aren't visible in process
    // arguments. Disable user curl config and use only the official HTTPS URL.
    let mut command = Command::new("curl");
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command
        .args([
            "--disable",
            "--silent",
            "--show-error",
            "--proto",
            "=https",
            "--connect-timeout",
            "10",
            "--max-time",
            "105",
            "--header",
            "Content-Type: application/x-www-form-urlencoded",
            "--data-binary",
            "@-",
            "--write-out",
            "\n%{http_code}",
            ENDPOINT,
        ])
        .env_remove("WILCOM_APP_ID")
        .env_remove("WILCOM_APP_KEY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("starting curl for the Wilcom export")?;
    let sent = child
        .stdin
        .take()
        .context("opening curl stdin")?
        .write_all(body.as_bytes());
    let response = child.wait_with_output().context("waiting for Wilcom")?;
    ensure!(
        response.status.success(),
        "couldn't reach Wilcom: {}",
        String::from_utf8_lossy(&response.stderr).trim()
    );
    sent.context("sending the Wilcom request")?;
    String::from_utf8(response.stdout).context("Wilcom returned a response that is not UTF-8")
}

param($action, $data)
$ProgressPreference = 'SilentlyContinue'
$ErrorActionPreference = 'Stop'
$base = 'C:\Program Files\Wilcom'
$desktop = Join-Path $base 'EmbroideryStudio_e4.2\BIN'
$shell = Join-Path $base 'Wilcom Shell Extension\BIN'
$interop = Join-Path $shell 'WDCEmbEngineInterop.dll'
$native = Join-Path $shell 'WDCEmbEngine.dll'
$version = (Get-Item -LiteralPath (Join-Path $desktop 'ES.EXE')).VersionInfo.FileVersion
if ($version -notlike 'e4.2H *(94-20045)*') { throw 'This bridge uses the native interfaces of Wilcom e4.2H build 94-20045.' }
if ($action -notin 'create', 'verify') { throw 'Unknown Wilcom bridge action.' }
$work = Join-Path ([IO.Path]::GetTempPath()) ('ZigzagEmb-' + [Guid]::NewGuid())
$exe = Join-Path $work 'Bridge.exe'
$source = if ($action -eq 'create') { Join-Path $work 'source.pes' } else { Join-Path $work 'design.emb' }
$emb = Join-Path $work 'candidate.emb'
$pes = Join-Path $work 'roundtrip.pes'
$pec = Join-Path $work 'roundtrip.pec'
$env:Path = "$shell;$desktop;$env:Path"
$src = @'
using System;
using System.IO;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Text;

public static class Bridge {
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode)]
    static extern IntPtr GetModuleHandle(string file);
    [DllImport("kernel32.dll", CharSet = CharSet.Ansi, ExactSpelling = true)]
    static extern IntPtr GetProcAddress(IntPtr module, string name);
    [UnmanagedFunctionPointer(CallingConvention.Cdecl, CharSet = CharSet.Unicode)]
    delegate IntPtr StringFactory(IntPtr result, [MarshalAs(UnmanagedType.LPWStr)] string text);
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    delegate IntPtr Constructor(IntPtr instance, IntPtr name);
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    delegate void SaveDesign(IntPtr instance, IntPtr name, IntPtr version);
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    delegate void Destroy(IntPtr instance);
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    delegate void ChangeMinimum(IntPtr document, int length);

    static T Symbol<T>(string moduleName, string name) where T : class {
        var module = GetModuleHandle(moduleName);
        if (module == IntPtr.Zero) throw new InvalidOperationException("Wilcom did not load " + moduleName);
        var address = GetProcAddress(module, name);
        if (address == IntPtr.Zero) throw new InvalidOperationException("Missing Wilcom entry point " + name);
        return (T)(object)Marshal.GetDelegateForFunctionPointer(address, typeof(T));
    }

    static IntPtr Reserve(int size) {
        var address = Marshal.AllocHGlobal(size);
        Marshal.Copy(new byte[size], 0, address, size);
        return address;
    }

    static IntPtr WideString(StringFactory make, string text) {
        var storage = Reserve(256);
        if (make(storage, text) != storage) throw new InvalidOperationException("Unexpected Wilcom string ABI");
        return storage;
    }

    static void Export(string action, string interop, string source, string firstOutput, string secondOutput) {
        var engine = Assembly.LoadFrom(interop).GetType("Wilcom.Engines.WDCEmbEngine.WDCEmbEngine", true);
        engine.GetMethod("GetDesignInfo").Invoke(null, new object[] { source });
        var make = Symbol<StringFactory>("WESSYS.DLL", "?RemoveStartEndQuotes@@YA?AVWideString@@PEB_W@Z");
        var open = Symbol<Constructor>("IMPORT.DLL", "??0Design@WDCEmbEngine@@QEAA@AEBVWideString@@@Z");
        var save = Symbol<SaveDesign>("IMPORT.DLL", "?Save@Design@WDCEmbEngine@@QEAAXAEBVWideString@@0@Z");
        var close = Symbol<Destroy>("IMPORT.DLL", "??1Design@WDCEmbEngine@@UEAA@XZ");
        var design = Reserve(65536);
        try {
            if (open(design, WideString(make, source)) != design) throw new InvalidOperationException("Wilcom failed to open the design");
            try {
                if (action == "create") {
                    var set = Symbol<ChangeMinimum>("MOD1.DLL", "?ChangeMinimalStitch@DesignDocument@@QEAAXJ@Z");
                    // Build 94-20045 embeds the document after the design's vtable pointer.
                    set(IntPtr.Add(design, 8), 3); // 0.3 mm in Wilcom units.
                }
                var defaultVersion = WideString(make, String.Empty);
                save(design, WideString(make, firstOutput), defaultVersion);
                if (action == "verify") save(design, WideString(make, secondOutput), defaultVersion);
            } finally {
                close(design);
            }
        } finally {
            Marshal.FreeHGlobal(design);
        }
    }

    public static int Main(string[] args) {
        Console.OutputEncoding = new UTF8Encoding(false);
        try {
            Export(args[0], args[1], args[2], args[3], args[4]);
            return 0;
        } catch (Exception error) {
            Console.WriteLine(error.GetBaseException().Message);
            return 1;
        }
    }
}
'@
try {
    [void][IO.Directory]::CreateDirectory($work)
    [IO.File]::WriteAllBytes($source, [Convert]::FromBase64String($data))
    [xml]$cfg = Get-Content -LiteralPath (Join-Path $shell 'WilcomShellEngine.exe.config') -Raw
    $cfg.SelectSingleNode("/configuration/appSettings/add[@key='EngineDLL']").SetAttribute('value', $native)
    $cfg.Save("$exe.config")
    $provider = New-Object Microsoft.CSharp.CSharpCodeProvider
    $options = New-Object System.CodeDom.Compiler.CompilerParameters
    $options.GenerateExecutable = $true
    $options.OutputAssembly = $exe
    $options.CompilerOptions = '/platform:x64'
    $result = $provider.CompileAssemblyFromSource($options, [string[]]@($src))
    if ($result.Errors.HasErrors) { throw (($result.Errors | ForEach-Object { $_.ToString() }) -join [Environment]::NewLine) }

    $first = if ($action -eq 'create') { $emb } else { $pes }
    $start = New-Object System.Diagnostics.ProcessStartInfo
    $start.FileName = $exe
    $start.Arguments = (@($action, $interop, $source, $first, $pec) | ForEach-Object { '"' + $_ + '"' }) -join ' '
    $start.WorkingDirectory = $work
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.RedirectStandardOutput = $true
    $worker = [Diagnostics.Process]::Start($start)
    $read = $worker.StandardOutput.ReadToEndAsync()
    if (!$worker.WaitForExit(45000)) {
        $worker.Kill()
        $worker.WaitForExit()
        throw 'Wilcom conversion timed out.'
    }
    if ($worker.ExitCode -ne 0) { throw "Wilcom conversion exited with $($worker.ExitCode). $($read.Result.Trim())" }
    if ($action -eq 'create') {
        @{ emb = [Convert]::ToBase64String([IO.File]::ReadAllBytes($emb)) } | ConvertTo-Json -Compress
    } else {
        @{
            pes = [Convert]::ToBase64String([IO.File]::ReadAllBytes($pes))
            pec = [Convert]::ToBase64String([IO.File]::ReadAllBytes($pec))
        } | ConvertTo-Json -Compress
    }
} finally {
    if (Test-Path -LiteralPath $work) { Remove-Item -LiteralPath $work -Recurse -Force }
}

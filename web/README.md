# ZigZag Web

浏览器版支持导入 UTF-8 SVG、修改面料和对象的刺绣参数、预览针迹、下载 PES/DST，以及保存带参数的可编辑 SVG。SVG 和针迹在浏览器的 Web Worker 中处理。含文字的图稿建议先把文字转为轮廓。位图需先转为矢量路径。

本地构建需要 Rust 1.95 或更新版本。

    rustup target add wasm32-unknown-unknown
    cargo install wasm-bindgen-cli --version 0.2.129 --locked
    ./web/build.sh
    python3 -m http.server 8080 --bind 127.0.0.1 --directory web/dist

访问 http://127.0.0.1:8080。把 web/dist 发布到静态站点后即可分享网址。静态服务器须以 application/wasm 提供 .wasm 文件。网页处理单个不超过 5 MiB、宽高各不超过 500 mm 的 SVG，单次计算最多等待 30 秒。保存可编辑 SVG 后，可以拿到另一台电脑继续编辑。

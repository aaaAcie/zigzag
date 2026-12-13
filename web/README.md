# ZigZag Web

浏览器版沿用中文客户端的文件、编辑、对象和视图菜单，以及图层、针迹、绣线和文档面板。打开 UTF-8 SVG 后，在画布或图层中选对象，调整针法和参数，或在画布拖动对象。参数修改后自动更新针迹，可撤销和重做。用底部时间轴模拟走针，再从工具栏导出机器文件或保存可编辑 SVG。

机器预设与刺绣引擎共用项目库。选择 Brother M370M 后，绣框为 100 × 100 mm，导出菜单优先显示 PES。图稿和针迹在浏览器的 Web Worker 中处理。

浏览器版目前支持 SVG 图稿编辑和机器文件导出。客户端的路径节点编辑、位图描摹、本机 Agent 和 Skitch 蓝牙直传仍由桌面端提供。含文字的 SVG 建议先将文字转为轮廓。

本地构建需要 Rust 1.95 或更新版本。

    rustup target add wasm32-unknown-unknown
    cargo install wasm-bindgen-cli --version 0.2.129 --locked
    ./web/build.sh
    python3 -m http.server 8080 --bind 127.0.0.1 --directory web/dist

访问 http://127.0.0.1:8080。把 web/dist 发布到静态站点后即可分享网址。静态服务器须以 application/wasm 提供 .wasm 文件。网页处理单个不超过 5 MiB、宽高各不超过 500 mm 的 SVG，单次计算最多等待 30 秒。保存可编辑 SVG 后，可以拿到另一台电脑继续编辑。

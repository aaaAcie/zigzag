# ZigZag 刺绣零剪线规划原理与行业工艺体系

本文档专门系统梳理 ZigZag 现有的多级剪线规划引擎（`guarded_fill_graph` + `optimize_region_order` + `extra-running-mm` 回走图）、行业里成熟的降剪线经验、所有技巧背后的统一数学本质，以及进一步把剪线压进个位数（≤ 9 次）的下一阶段优化方向。

---

## 一、现有剪线规划引擎用了哪些方法？（源码级 6 层拆解）

ZigZag 目前的剪线优化由 **底层确定性多级路由引擎**（`src/design/`）与 **上层 AI 打版几何收束**（`src/craft/`）两大部分组成，共 6 层：

### 第 1 层：对象内区域图与预留暗道（`guarded_fill_graph` + `src/design/section_graph.rs` + `postman_probe.rs`）
针对单个带孔、U 形、多瓣的复杂榻榻米（如龟背竹叶底）：
- 将扫描线填充拆分为若干连续区段（`Piece`），把每个区段当成图中的**必走边**，把「尚未绣制区域内部的隐藏过线」当成**可选暗道**；
- **暗道切分（`split_at_underpath`）**：在既有针点处把挡路区段拆分，允许针先穿过未绣区下方，随后再回来绣覆其上；
- **远端回填（`fill_back_from_far_end`）**：把剪线后方的分支提前移到交汇口之前，从远端往交汇枢纽回填，从而借用中间尚未绣制的针区作暗道；
- **推迟阻塞行（`defer_blocking_rows`）**：延后容易阻断后续通道的行段；
- **可选 CP-SAT 中国邮递员求解（`postman_probe.rs`）**：通过 OR-Tools 对顽固多瓣区做精确邮递员寻优。
- 实测效果：像斑锦龟背竹的连续叶底，对象内剪线可以直接从 **10 次清零到 0 次**。

### 第 2 层：跨色层子集 DP 藏底排色（`src/design/region_tour.rs::color_schedule`）
- 在尊重上下遮挡 DAG 的前提下，通过精确子集 DP（色数 > 6 时束宽剪枝）计算：**如果剩余尚未绣制的色块全并在一起当“地下屋顶”，当前色还剩多少个互不相连的连通分量（`components - 1`）**；
- 自动把碎岛多、容易被后绣色块盖住的颜色排在前面先绣，让它借用 `TravelHow::Under`（最长 50 mm）躲在后绣色块底下 **0 剪线跨岛直连**。

### 第 3 层：无损平面化 + 先碎后整藏底走线（`src/craft/route.rs::planarize_and_patch_first` + `consolidate_for_low_trims`）
> **解答：之前是不是漏了「反向藏底走线」？**
> 准确说是**「引擎里写了一半思路，但被上游几何锁死了，且没接入主链路」**：
> 1. `region_tour.rs::color_schedule` 里原本就有子集 DP 藏底排色，但之前只挂在 `zigzag convert --fill-graph-all --region-route` 命令行开关里，Web 端与 AI 打版链路压根没调用；
> 2. 更致命的是，`region_tour.rs:1146` 规定只要两个色块存在重叠（`area > 0.01`），就会建一条**硬遮挡依赖边**。而矢量化（`preview`）和自然叠绣（`layered`）输出的都是上下堆叠多边形，直接把 DAG 锁死，`color_schedule` 一个色块都挪不动！
> 3. **解法**：新增 `planarize_and_patch_first`，先把主体填充按 Z 序做**无损平面化挖空**（留 0.3 mm 拉缩咬边防白缝），把极细高光/描边锁在顶层防被吞，彻底解开 DAG 死锁；同时遵守行业**防透色铁律（绝不让深黑线藏在纯白底下）**，按真实离散岛数自动比对 4 种排层方案（先碎斑后连通色 / 按连通度排层 / 先浅后深 / 同色归并），仅采纳严格降剪线且零外露跳线的方案。

### 第 4 层：同色块内 TSP 区域巡游 + 联合端口调优（`src/design/region_tour.rs::optimize` + `paired_ports`）
- 对同一色段内的连续对象做位掩码精确 DP 巡游（`MAX_REGIONS = 16`）；
- 联合调整相邻两块的进针点与出针点（`Keep` / `Rotate` 旋转闭合起点 / `Reverse` 翻转首尾区段），让上一块的收针正好贴着下一块的起针，或落入后绣覆盖区 `Zone` 可达范围内。

### 第 5 层：缎面自动分支 & 未来缎面走廊（`src/design/satin_corridor.rs`）
- **Tier 2 缎面自动分支**：针对 `L / Y / T / 工` 形分叉开放缎面，先沿中心线走一根埋藏单针底线到远端，再纯单层缎面覆回，实现 **0 剪线**且比双层来回缎面省约 70% 线量；
- **未来缎面走廊**：把**尚未绣制的后置缎面中心线**当成隐形隧道，让先绣色块沿着它暗渡。

### 第 6 层：伪装内缩贴边走线 + 已绣同色线回走图（`src/design/edge_walk.rs` + `src/design/sewn_graph.rs`）
- **Tier 3b 内缩贴边走线**：当同色凹瓣之间没有未绣暗道可用时，沿已绣同色榻榻米边缘内缩 `0.25 mm`（窄瓣 `0.12 mm`）走一根单针暗线，藏在边缘底缝与拉缩卷边中；
- **Tier 3c 多跳联合桥接**：把内缩贴边轨与未来覆盖区拼成一个联合图求最短路；
- **已绣同色线回走图（`--extra-running-mm` / `retrace_limit`）**：把该色已绣出的所有真实针迹线段与交点建成平面开关图（交点 = 道岔），用 Dijkstra 找最短回走路径，顺着已绣同色针迹「借道返回」新起点，彻底消除断线剪线且不露异色明线。

---

## 二、所有降剪线方法的共同本质（第一性原理）

不管是 ZigZag 现有的 6 层算法，还是 Wilcom / Hatch / Tajima 老师傅的经验，拆到最底层全都是**同一个图论模型**：

把整幅刺绣看成一张混合图 $G = (V, E_{\text{req}} \cup E_{\text{free}})$：
- **$E_{\text{req}}$（必走边）**：最终必须呈现在布面上的针迹（每个榻榻米区段、每段缎面、每条细脉）；
- **$E_{\text{free}}$（免费隐形边）**：肉眼看不见、不破坏正面光泽、且不把布绣成铁板的合法暗道（未绣区下方、后绣色块下方、后绣包边下方、已绣同色针迹之上、同色内缩 0.25 mm 边缘、低对比融合区）。

任何走线方案的**理论剪线次数下界**严格受限于连通分量数 $C$ 与奇度顶点数 $O$：

$$\text{Trims} \ge (C - 1) + \max\!\left(0,\ \frac{O}{2} - 1\right)$$

因此，古往今来**所有**降剪线技巧，本质上只做这三件事之一：

| 维度 | 数学目标 | 对应技术手段 |
| :--- | :--- | :--- |
| **1. 修“地下隧道”** | 扩大隐形边集合 $E_{\text{free}}$，把孤岛连通 | 平面化 + 反向藏底排色（先碎后整）、未来缎面/包边环城高速、已绣同色回走图、0.25 mm 内缩贴边、未绣区预留暗道、安全 `blend` |
| **2. 源头消碎岛** | 直接降低必走图的连通分量数 $C$ | 吸收非焦点微噪点、归并肉眼近同色、合并相邻同色块、动态调针角消凹形分叉、密集簇点连续化、裸布飞白归拢 |
| **3. 一笔画欧拉化** | 降低奇度顶点数 $O$、解放进出端口自由度 | 细脉/卡通描边抽骨架走邮递员双程回走、榻榻米双半程折返自由定进出点、缎面中心线埋藏分支、块间联合端口旋转/翻转 |

---

## 三、V5 零剪线七大进阶技术（✅ 已全部实装并实测验证）

对照上述三维度，以下 **7 项行业进阶技术** 现已全部接入 ZigZag 零剪线引擎（`src/design.rs`、`src/stitch/fill.rs`、`src/design/region_tour.rs`、`src/design/satin_corridor.rs`、`src/craft/route.rs` 与 Web/CLI）：

### 1. ✅ 解除 `_o=N` 对 `region_tour` 的误锁（`allow_reorder_ordered`）
- **根因**：`Document::sync()` 在按色排序后会往 SVG ID 写入 `o=0, o=1...`（`params.order = Some(k)`），导致 `src/design/region_tour.rs` 的 `movable(i)` 和 `color_schedule` 误以为用户手动锁定了顺序，直接跳过 TSP 巡游、`paired_ports`、`closest_join` 和 `color_schedule`。
- **实装**：在 `PlanOptions` 新增 `allow_reorder_ordered: bool`（在 `plan_design_optimized` 中启用），全面释放 `region_tour` 的跨块零剪线威力。

### 2. ✅ 榻榻米「双半程折返自由进出针（Two-Pass Entry + Exit）」
- **实装**：在 `FillParams` 中新增 `entry_target: Option<P>` 与 `PlanOptions::closest_join_entries`，与既有 `exit_target` 组成双向 Closest Join。当下一色块入口位于某单调区段腰部时，先从腰部进针在未绣半区内部走一条完全被面针覆盖的埋底骨架线到达顶端，再连续绣完上下两半区（`skip=1` 与 `skip=2` 均已覆盖），单条连续针路实现零内部剪线。

### 3. ✅ 动态针角微调消分叉（Angle-Aware Routing ±25°）
- **实装**：在 `PlanOptions` 新增 `angle_route_window_deg: f64`（默认 `25.0°`），并在 `src/craft/route.rs` 实现 `optimize_internal_trim_angles`，对仍存在扫描线分段的凹形色块在 `±25°` 内搜索最少区段针角并写回文档。实测在 `monstera` 消除 **99 处**内部断段、在 `shiba` 消除 **92 处**内部断段、在 `embphoto` 消除 **87 处**内部断段。

### 4. ✅ 卡通细轮廓「骨架中心线化 + 欧拉单笔画（Redwork / Blackwork）」
- **实装**：`skeletonize_thin_outlines_to_strokes` 自动识别狭长细轮廓填形（`est_w <= 1.15–1.45 mm`、非实体大块、避开眼睛与外包边），在 2D 栅格上执行 **Zhang-Suen 单像素细化**、去毛刺与 RDP 简化，并接入 `stitch::stroke::joined` 欧拉一笔画走针（三重豆针 `r=3`），受严格剪线/密度/外露护栏保护。

### 5. ✅ 外包边「环城地下高速（Outline / Border Conduit）」
- **实装**：扩展 `src/design/satin_corridor.rs` 中的 `Corridor::for_shape`，除缎面外，也将后绣的粗走针（`Kind::Run` 且 `repeats >= 2` 或 `width >= 8.0`）与细描边填形（`est_w` 在 `0.5–3.5 mm`）纳入环城隐形走廊，允许内部先绣色块沿外框内侧借道隐藏跳线。

### 6. ✅ 密集小点簇连续化（花蕊/法结/星点串联）
- **实装**：`chain_dense_dot_clusters` 识别落在填充背景内部的密集短线簇（单对象多子路径或同色多短线对象），通过最近邻 TSP 排序后，对每个花蕊保持原有多股饱满回针（`前→后→前` 三重线），仅在完全位于填充区域内的短间隙（`≤ 4.5–6.5 mm`）用极细单股走针桥接，绝不跨越裸布。

### 7. ✅ 机型感知权衡（家用单针机 vs 商用多针机）
- **实装**：在 `src/craft/route.rs` 新增 `MachineClass`（`SingleNeedle` / `MultiNeedle`，支持按机型 ID 自动推断），并接入 CLI `--multi-needle`、HTTP API `machineClass` 与极简工作台「绣花机类型」下拉框：
  - **家用单针机（默认）**：严格优先 `N 色 = N 色段`，避免人工反复换线；
  - **商用多针机**：启用 `split_base_for_multineedle`，在满足「每多 1 次自动换针至少省 4 次剪线 + 零外露跳线 + 不破坏遮挡」时，拆出相邻覆盖块夹住碎斑色块以打破互遮死锁。

### V4b → V5 六类真实样本实测对比

| 测试样本 | 题材类型 | 基线剪线 | V4b 剪线 | **V5 剪线** | 较 V4b 降幅 | 色段 | 针数 | 峰值密度 |
| :--- | :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| `badge` | 极简扁平徽章 | 3 | 0 | **0** | 持平（0 剪线） | 4 | 1,447 | 3.6 /mm² |
| `anthurium` | 细脉植物叶片 | 19 | 2 | **2** | 持平（极低） | 2 | 2,015 | 5.0 /mm² |
| `embphoto` | 斑锦叠绣实拍图 | 45 | 15 | **12** | **-20%** | 7 | 9,252 | 8.7 /mm² |
| `shiba` | 卡通粗描边柴犬 | 59 | 25 | **11** | **-56%** | 5 | 6,030 | 6.7 /mm² |
| `monstera` | 镂空碎笔龟背竹 | 190 | 30 | **16** | **-47%** | 4 | 5,375 | 3.9 /mm² |
| `rose` | 流线针绘玫瑰花 | 22 | 26 | **21** | **-19%** | 7 | 17,150 | 12.9 /mm² |

---

## 四、附录：本地开发与热更新机制说明

- **后端 Rust（`src/` 下全部 `.rs` 文件）**：编译型二进制，**不会热更新**。修改后端代码后需重新编译并**重启 `zigzag serve`**：
  - 正式版：`cargo build --release --bin zigzag`
  - 日常快速迭代：`cargo build --profile trial --bin zigzag`（增量编译仅需十几秒，性能接近 release）
  - 自动重编重启（需安装 `cargo-watch`）：`cargo watch -w src -x 'run --profile trial --bin zigzag -- serve --port 8080'`
  - 例外：`~/Library/Application Support/ZigZag/mat_layered.json` 每次运行会自动热加载，改参数无需重编。
- **Web 前端静态资源（`web/*.html`、`web/*.js`、`web/*.css`）**：`zigzag serve` 每次请求都直接实时从磁盘读取 `web/` 目录，**无需重编译、无需重启后端**，改完浏览器直接刷新（`⌘R` / 硬刷新 `⇧⌘R`）即可立即生效。

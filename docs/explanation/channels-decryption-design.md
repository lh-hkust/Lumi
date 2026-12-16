# 视频号解密链路设计

**视频号走 finder-preview 纯 HTTP 请求面 + Rust 原生 Isaac64 前缀解密：无 Python、无 sidecar、无额外端口、无 MITM 代理、无第三方 API——平台差异只经能力声明与适配器边界暴露。**

> T 5.2（M5 平台扩展，FR-PL-02..05）设计先行文档。实现不在本文档内：落地按接入轨四步拆解（§8），经 Lead 交叉审查通过后另立实现任务。参考实现未钉死的端点行为一律 ASSUMPTION 标记（`douyin/list.rs` 模块注释的 ASSUMPTION 台账先例，本文 §9），留 L5 验证。

## 1. 背景与问题

视频号是 M5 接入的平台中唯一**媒体载荷本身加密**的平台，它给纯 Rust 单进程口径带来三个别家没有的问题：

1. **无公开匿名 API**：作品元数据没有匿名完整面——H5 匿名访问只回作者卡与封面（平台对媒体流和标题做了强鉴权），媒体地址与标题需要登录态凭据（§3.3）。
2. **载荷加密**：桌面客户端面的媒体文件前 131072 字节被 Isaac64 密钥流异或加密；finder-preview 面的媒体地址是否加密未被参考钉死（§5.1 双臂设计）。
3. **地址时效**：媒体地址与解密键逐响应轮换，必须同响应成对捕获（§5.4）。

[architecture.md](architecture.md) 分层图在核心引擎格里预留了「视频号解密」——本设计把解密放进平台插件层（`platform/wechat/`）而非核心引擎：FR-PL-06 与 `src-tauri/src/platform/mod.rs` 的防腐边界规定平台语义不越出适配器，核心对视频号唯一的认知是 `PlatformId` 与能力声明（§6）。分层图该格是粗粒度速写，以接入轨为准。

## 2. 事实基线：参考实现与研究来源

| 来源 | 钉死的事实 | 状态 |
|------|-----------|------|
| [aynakeya《微信视频号视频加密逆向》](https://www.aynakeya.com/blog/posts/wechat-video-encryption-reverse-engineer/)（2023-11） | 桌面客户端（xweb 渲染器）经 `stodownload` 地址下载的媒体文件被加密；解密 = 数据与 `decryptor_array` 异或，数组长度恒为 2^17 = 131072；数组由 `wasm_video_decode.wasm` 的 `wasm_isaac_generate`（Isaac64 PRNG，`WxIsaac64`）按种子生成；种子链：`FinderGetCommentDetail(objectid)` → `objectDesc.media.decodeKey` → seed；越窗（>131072）不异或；同一视频数组一致，不同视频不同 | 已钉死（逆向记录 + 断点观测） |
| [JohnABC/WechatSphDecrypt](https://github.com/JohnABC/WechatSphDecrypt)（Go，`decrypt.go`） | 独立解密工具：以十进制串 key 播种 Isaac64 → 异或文件前 131072 字节；支持加密 URL 与本地文件两种输入 | 机制一致，字节级播种细节需移植时比对（§5.2） |
| [changtimwu/wechat-video-downloader](https://github.com/changtimwu/wechat-video-downloader)（Python + 容器） | 桌面客户端面（`objectDesc` 形状）：视频 URL = `media.url + media.urlToken`；`objectDesc.media[0].decodeKey` 播种密钥流；**地址与键逐 API 响应轮换，必须成对捕获** | 已钉死（其 isaac64 移植即 JohnABC 的 Python 版） |
| [ucmao/media-parser `docs/parsers/wechat-channels.md`](https://github.com/ucmao/media-parser/blob/main/docs/parsers/wechat-channels.md) | 链接形态（`weixin.qq.com/sph/{id}`、`channels.weixin.qq.com/finder-preview/pages/sph?id={id}`）；`POST /finder-preview/api/feed/get_feed_info` 的匿名/授权两种请求体；匿名面只回作者与封面；授权面字段：`feedInfo.videoUrl` / `h264VideoInfo.videoUrl` / `h265VideoInfo.videoUrl`、图集 `picInfo[].url`、原声 `bgmInfo.bgmUrl` | 已钉死（其授权 token 经元宝代理换取——该来源方式本设计不采用，§10.4） |
| [Backtthefuture/video-transcript `scripts/sph_resolver.py`](https://github.com/Backtthefuture/video-transcript/blob/main/scripts/sph_resolver.py) | 完整请求形状：`_rid` = `{unix 秒的 16 进制}-{8 个随机 hex}`；`_pageUrl` 参数与 Referer 场景参数（`entry_card_type`/`comment_scene`/`appid`/`entry_scene`）；请求体 `{"baseReq":{"generalToken":…},"exportId":…}`；**对 channels.weixin.qq.com 不发任何 Cookie——generalToken 即凭据**；应答 `data.feedInfo.*` / `data.authorInfo.nickname`；归一优先序 `h264 → 基础 videoUrl → h265` 与「作者-描述」标题合成出自其 `profile_from_feed` 函数 | 已钉死 |
| [ltaoo/wx_channels_download Discussion #250](https://github.com/ltaoo/wx_channels_download/discussions/250)（2025-12） | 「加密链接下载后多一步解密，解密可以完全在收集侧做」的路线判断；不借助视频号 JS 能力获取直链是社区仍悬而未决的开放问题 | 路线佐证 |
| [lecepin/WeChatVideoDownloader](https://github.com/lecepin/WeChatVideoDownloader)（4.7k star） | MITM 拦截路线的旗舰实现；**2024-05 归档、代码已删** | 路线否决依据（§10.1） |

**许可口径**：Isaac64 是 Bob Jenkins 1996 年公开发表的伪随机数生成算法（算法本身不受上述仓库许可约束）；Rust 实现按公开算法规格编写，JohnABC 仓库无 LICENSE 文件——只作机制参照与金标比对来源，**不移植其源码**。代码注释沿用参考来源标注纪律（`// Reference: …`，同 douyin 签名引擎对 jiji262/douyin-downloader (MIT) 的标注方式）。

## 3. 请求面设计

### 3.1 URL 识别面

| 类别 | 形态 | 结果 |
|------|------|------|
| 短链 | `weixin.qq.com/sph/{id}`（分享文案中夹带亦识别） | 异步 302 展开后按落点归类（`douyin/url.rs` 短链先例） |
| 预览长链 | `channels.weixin.qq.com/finder-preview/pages/sph?id={id}` | `single_work`（纯同步零 IO） |
| 其他 weixin/channels 链接 | 未匹配上述两类 | `AdapterError::UnsupportedLink`（携带原文） |

- `WorkId` = URL 携带的 sph 短码（短链码 / `id=` 参数）：作品标识来自链接本体（douyin 以 URL 的 video id 为 work_id 的同口径），不从应答回读。短链 302 展开后落点为 finder-preview 长链——该落点行为是 ASSUMPTION-02（参考只给出两种形态、未给出跳转记录）。
- 短链展开沿用 [`ShortLinkFailure`](../../src-tauri/src/platform/contract.rs) 四类子因（Network / NotARedirect / MissingLocation / RedirectLoop）与跳数封顶（douyin 的 5 跳阈值口径）。
- 识别 ≤1s 硬指标沿用：`recognize` 纯同步快路径，唯一 IO 是短链 302 展开。

### 3.2 元数据 API 调用链（端点、参数、生成方式）

| 项 | 值 | 来源与生成方式 |
|---|---|---|
| 端点 | `POST https://channels.weixin.qq.com/finder-preview/api/feed/get_feed_info` | 代码常量（与参考一致） |
| 查询参数 | `_rid`、`_pageUrl` | `_rid` 为**客户端生成**的随机串：`{unix 秒的 16 进制}-{8 个随机 hex}`（不参与任何摘要，仅为请求标识）；`_pageUrl` 取 `[wechat].feed_page_url`（§4）URL 编码 |
| 请求头 | `Content-Type: application/json`、`Origin`、`Referer`（`Referer` 携带 `token`/`eid` 与场景参数）、桌面 UA | Referer 的场景参数 `entry_card_type` / `comment_scene` / `appid` / `entry_scene` 全部取 `[wechat]` 配置段（§4）；UA 为代码常量 |
| 请求体（短链面） | `{"baseReq": {"generalToken": <token>}, "shortUri": <sph id>}` | token 来自认证面（§3.3） |
| 请求体（exportId 面） | `{"baseReq": {"generalToken": <token>}, "exportId": <eid>}` | 同上；`eid`（exportId）与 token 同源的会话内换取端点未钉死（ASSUMPTION-01，§9） |
| 应答 | `data.feedInfo.*`、`data.authorInfo.*` | 归一见下表 |

应答 → [`WorkMeta`](../../src-tauri/src/platform/contract.rs) 归一表：

| WorkMeta 字段 | feed 面字段 | 说明 |
|---|---|---|
| `work_id` | URL 的 sph 短码 | 身份来自链接（§3.1）；同一作品是否可能有多个短码留 L5 观察 |
| `title` | `authorInfo.nickname` + `feedInfo` 描述/标题字段的合成（参考实现口径：`作者-描述`） | 授权面标题字段名未钉死（ASSUMPTION-04）；「作者-描述」合成口径出自 sph_resolver 的 `profile_from_feed`（§2） |
| `description` | `feedInfo` 描述字段 | 同上 |
| `cover_url` | `feedInfo` 封面字段 | 字段名未钉死（ASSUMPTION-04）；匿名面也回封面 |
| `published_at` | 未钉死 | 参考未提取发布时间；有则归一、无则 `None`（ASSUMPTION-04） |
| `media`（视频） | `h264VideoInfo.videoUrl` → `videoUrl` → `h265VideoInfo.videoUrl` | 参考实现的优先序：h264 → 基础 → h265（sph_resolver 的 `profile_from_feed`：`h264 or base or h265`，§2） |
| `media`（图集） | `picInfo[].url`，数组顺序即 `position` | `mediaType == 2` 时 videoUrl 为空 |
| `media`（音频） | `bgmInfo.bgmUrl` | 原声音轨 |
| `raw_json` | 全应答（generalToken 及同类凭据键脱敏后留存） | 审计载荷唯一保留通道；脱敏测试见 §7 |
| 点赞/收藏等统计 | `feedInfo.*CountFmt` | **不是契约字段**——只随 raw_json 审计留存（契约无统计位，不越权扩字段） |

### 3.3 认证面：generalToken 是唯一门禁凭据

钉死的事实：参考实现对 `channels.weixin.qq.com` **不发任何 Cookie**——请求的准入凭据是 `baseReq.generalToken`（+ 短链 id 或 exportId），不是 Cookie、也不是请求签名。匿名面（`generalToken: ""`）被平台降级为作者卡 + 封面（§1）。

参考实现换取 token 的方式（腾讯元宝接口代理）被本设计否决（§10.4）。本设计把 token 来源隔离在一个 **TokenSource 缝**后面（`platform/wechat/token.rs`，§8.1），元数据链下游对来源无感知。两条候选实现 lane：

| Lane | 做法 | 依据与风险 |
|---|---|---|
| A（主） | 账号上下文的平台登录流（Tauri WebView 先例）建立 `channels.weixin.qq.com` 会话，适配器经文档化端点用会话逐次换取 generalToken | 换取端点未被任何参考钉死（**ASSUMPTION-01**）——L5 用真实登录会话定案 |
| B（备） | 隐藏桥窗先例（T U.19 page-bridge：douyin 用隐藏 WebView 让页面自己的 JS 完成门禁请求）：wechat 本地桥窗加载已登录预览页，由页面调用完成 token 交换（或整个 get_feed_info） | 复刻已验证的桥窗模式（`platform/douyin/bridge/` 的做法，不改 douyin 任何代码）；页面调用面同样未钉死 |

设计约束：两 lane 可替换；lane 定案不改变 §3.2 的请求面与 §5 的解密链；若 L5 发现凭据形态与 [`AdapterSession`](../../src-tauri/src/platform/contract.rs)（现形状为 Cookie header 值）不匹配（token 即凭据、无 Cookie 面），按 §11 决策点 2 上报，不自行绕过。

### 3.4 请求签名：这个面没有签名

finder-preview 面**没有 `a_bogus`/`X-Bogus` 的对应物**：`_rid` 只是客户端生成的随机串（不参与任何摘要），准入靠 generalToken。这决定 `[wechat]` 配置段不装盐值、只装平台参数（§4），也决定视频号**不需要**复用 `platform/douyin/sign/` 的任何签名模块（与 T 5.1 TikTok「与抖音同源」相反——视频号与抖音签名不同源，为独立链路）。

### 3.5 错误翻译（防腐层）

raw 拒绝面 → [`AdapterError`](../../src-tauri/src/platform/contract.rs) 标准变体，平台错误码绝不越出适配器边界：

| 观测 | 翻译 | 说明 |
|---|---|---|
| 无登录态调 `fetch_work_meta` | `LoginExpired`（前置拒绝） | 适配器自身的前置门禁（能力声明为全 false 门禁面，见 §6）——无会话即无 lane 可产出 token，登录数据没有匿名形态可试 |
| 匿名/空 token 的降级应答（只有作者卡） | `LoginExpired` | 降级面即门禁信号（douyin `is_login_required` 分类器先例） |
| token 失效的拒绝应答 | `LoginExpired` | 拒绝面具体形状未钉死（ASSUMPTION-03），先按参考实现的错误阶段归类 |
| HTTP 429 / 限流 | `RateLimited`（带 `retry_after` 若平台给出） | ERR-01 自动退避 |
| 链接失效 / 内容不存在 | `TargetNotFound` | 参考实现 `WECHAT_PARSE_EMPTY` 阶段的对应语义 |
| 传输失败 | `Network` | 唯一传输级可重试桶 |
| 应答但不可用（非 JSON、空体、5xx） | `SignFailure` | **沿用 douyin list 链的语义拉伸**（「签名失败」桶作为 answered-but-unusable 的可重试桶，喂引擎等待-重试环）；视频号无签名却沿用此桶需 Lead 确认（§11 决策点 4） |
| 付费/受限内容 | `PaidContent` / `DrmContent` | 本面付费信号字段未钉死（ASSUMPTION-03）；合规红线不因解密链存在而放松——检测到付费/DRM 标记即拒绝下载，解密计划绝不覆盖拒绝 |

**已知残留（2026-12-16 裁决附带）**：管线不按能力声明拦截 `single_work`——J1 粘贴预览仍会调 `fetch_work_meta`；无 lane 时如实答 `login_expired`，但该错误的文案指向「重新登录」，而重登面仅抖音（视频号无账号登录面）。此残留随 token lane / 视频号账号登录面专项处置（§11 决策点 6），本版不自行绕过。

## 4. sign_config.toml `[wechat]` 段键位设计

盐值/平台参数一律外部化（AGENTS.md「配置与源码分离」）。§3.4 已声明本面无签名盐，`[wechat]` 段因此装**平台可轮换的请求面与解密参数**：

```toml
[wechat]
# finder-preview feed 接口的页面上下文（_pageUrl 与 Referer 携带；平台可轮换）。
feed_page_url = "https://channels.weixin.qq.com/finder-preview/pages/feed"
entry_card_type = 48
comment_scene = 39
appid = 0
entry_scene = 0
# Isaac64 前缀解密的加密窗口字节数（逆向观测常量 2^17；随平台 wasm 版本可轮换）。
decrypt_prefix_bytes = 131072
```

| 键 | 类型 | 为什么外部化 |
|---|---|---|
| `feed_page_url` | string | `_pageUrl` 参数与 Referer 同源引用；平台改页面路径时改配置即恢复 |
| `entry_card_type` / `comment_scene` / `appid` / `entry_scene` | integer | Referer 场景参数，平台随页面改版漂移 |
| `decrypt_prefix_bytes` | integer | 加密窗口是逆向观测值而非协议文档值；平台换 wasm 版本改窗口时，改配置即可（换盐精神的解密对应物） |

- Loader 放 `platform/wechat/config.rs`，逐字镜像 `platform/douyin/sign/config.rs` 的纪律：查找顺序（`$LUMICATCH_SIGN_CONFIG` → exe 旁 → 工作目录 → `../`）、缺文件/缺键/类型错的显式报错（报错指名 `wechat.<key>`），绝不静默默认值。
- **缺段行为决策**（预填，实现任务照此落并测试）：用户旧配置（视频号发布前的版本）缺 `[wechat]` 段时——**响亮报错 + 视频号不注册，应用不 brick**（其余平台照常）。与 `[douyin]`「启动即报错」口径的差异及理由：douyin 是首发平台的自身签名链，缺段即本平台不可用；wechat 是后加平台，旧配置必须继续工作，缺段只降级本平台。此口径与 T 5.1 TikTok 的 `[tiktok]` 裁决一致（M5 playbook 既有先例），差异说明随实现任务的 CHANGELOG 条目落地。

## 5. 解密链路设计

### 5.1 两个加密面：地址时效面与载荷加密面

| 面 | 机制 | 设计响应 |
|---|---|---|
| **地址时效面**（时效处理） | 媒体地址（`url + urlToken` 拼接成完整地址）与解密键**逐 API 响应轮换**；`stodownload` 族地址带时效 | 地址与键在同一次 `fetch_work_meta` 应答中**成对捕获**（一个 `WorkMeta` 内自洽）；过期地址的处理见 §5.4 |
| **载荷加密面**（解密核心） | 媒体文件前 `decrypt_prefix_bytes`（观测 131072）字节被 Isaac64 密钥流异或；种子为应答携带的 `decodeKey` | Rust 原生前缀异或解密（§5.2），种子经 `WorkMeta` 携带（raw_json 留存）、变换经 §5.3 的缝跨边界 |

**双臂预期**（L5 定案，两者都已设计、都已测试）：

- **A 臂（直链臂，主预期）**：授权态 finder-preview 应答的 `videoUrl` 族即直链（ucmao 口径「原始未加密 MP4 直链」）——直接下载、不解密（§5.3 推荐拆分的第一段即只落此臂）。
- **B 臂（加密臂，回退）**：地址为 `stodownload` 族（`finder.video.qq.com/251/20304/stodownload?encfilekey=…`）时，载荷走 Isaac64 前缀解密（本臂的落地属 §5.3 推荐拆分的第二段——契约演进专项）；**finder-preview 应答是否携带 decodeKey、字段名是什么未钉死**（ASSUMPTION-03——桌面客户端面的 `objectDesc.media[0].decodeKey` 已钉死，但那是 MITM 路线的形状，本链未引用）。若 L5 证实加密臂无键可取，按 §11 决策点 5 上报（该形态作品的采集能力受影响，如实降能力声明，不夸大）。

### 5.2 Isaac64 前缀异或解密（纯 Rust 原生）

机制（§2 已钉死的来源）：`decodeKey` 播种 Isaac64 PRNG → 生成密钥流 → 与文件**前 N 字节**（N = `[wechat].decrypt_prefix_bytes`）异或；越窗字节原样通过。

- **实现位置**：`platform/wechat/decrypt.rs`，纯函数、零 IO、零新依赖（Isaac64 是 ~200 行的纯算法移植，无 crate 需求——依赖治理 R1–R4 无新条目）。
- **一致性纪律**：对齐签名引擎的逐字节一致性策略（[sign-engine-design.md](sign-engine-design.md)「验证策略」）——Rust 输出与独立参考实现生成的金标向量逐字节比对（`tests/fixtures/golden/wechat/`，§7）；种子播种的字节级细节以金标向量钉死，不以文字描述为准。
- **流式与断点**：文件管理器按 256KB chunk 流式落盘（architecture.md 数据流口径）——变换在流上包裹一层前缀窗口：窗口内字节异或、窗口外原样；下载从窗口内偏移续传（Range 断点）时，密钥流从种子再生至该偏移（≤128KiB 窗口内再生，微秒级），不必从头变换已跳过的字节。
- **合规边界**：前缀异或是**可寻址的格式变换**（官方客户端同样按此还原后播放，无许可获取流程），不属 DRM；付费/DRM 内容的拒绝线（§3.5 末行）优先于任何解密——解密计划从不覆盖 `PaidContent`/`DrmContent` 拒绝。

### 5.3 解密计划跨边界：防腐层的加法演进（Lead 决策点 1）

问题：`WorkMeta`/`MediaResource` 是平台中立契约——按现有契约**没有任何合法通道**让「每作品的解密种子」跨出适配器（`raw_json` 是审计专用、「never part of any decision」；适配器无状态、不得落盘；URL 里夹带种子会污染真实地址，拒绝）。同时接入轨规定新平台只许动 `AdapterRegistry`（mod.rs）+ 注册行，而任何下载期解密都必然触及契约或下载半部——**这是本设计发现的规格缺口**，三案备选、架构上最省的是 A 案但落点在核心四上下文内，由 Lead 裁决（§11）：

| 案 | 做法 | 触及面 | 权衡 |
|---|---|---|---|
| **A（架构最省；落点跨核心四上下文——先推翻级，须专项裁决）** | `PlatformAdapter` 加 trait 方法（**默认恒等**——`list_following` 默认拒绝的同一先例：默认实现让既有适配器与骨架平台零改动保持诚实）：`fn media_stream_transform(&self, meta: &WorkMeta, media: &MediaResource, inner: Box<dyn AsyncRead + Send>, start_offset: u64) -> Box<dyn AsyncRead + Send>`——默认实现原样返回 `inner`（恒等＝透传内层流，**不自做 HTTP 抓取**）；wechat 覆写之，用**自己保留在 `raw_json` 里的应答**回读种子：`start_offset` 在前缀窗口内时先把密钥流从种子再生至该偏移（§5.2 的断点口径）再包裹 `inner`，窗口外等同恒等。核心只透传不透明流，算法与种子完全驻留 `platform/wechat/` | `platform/mod.rs`（trait 默认方法）+ 两处核心落点（见权衡列） | 契约类型零改动（`MediaResource` 不加字段，不动 douyin/tiktok/mock 的构造点）；种子经适配器**自己**的审计载荷回读。**落点在 M5 冻结的核心四上下文内**：`src-tauri/src/storage/download/`（256KB chunk→.part 的下载半部本体，storage 上下文——变换包裹处）与 `src-tauri/src/core/acquisition/pipeline.rs` ~L587（`DownloadRequest` 构造/候选流出点，core acquisition 上下文——`inner`/`start_offset` 供出处）——按 M5 阶段边界（核心四上下文任何修改＝架构违规，先推翻设计再谈接入）**属先推翻级**，须 Lead 显式裁决豁免或推迟后方可动工 |
| B | `MediaResource` 加可选 `decrypt: Option<DecryptPlan>` 数据字段 | `contract.rs` + **所有**构造 `MediaResource` 的适配器（douyin 只读红线即被触碰） | 数据更显式，但构造点破裂 = 改 douyin/**，架构违规 |
| C | 落盘后校验阶段修复 | 存储层校验/修复通道 | 多一趟全文件 IO；修复步骤仍需平台知识，问题未消失只是后移 |

A 案的种子回读合法性说明：`raw_json` 的「不可解读」约束面向**核心与 UI 消费者**；产出它的适配器重读自己保留的平台应答，是防腐层内部事务，不构成平台语义越界（回读键为脱敏白名单外的普通字段——`decodeKey` 不是用户凭据，不在脱敏清单，§7）。

**推荐拆分（本设计的落地路径，规避先推翻级）**：

- **第一段（本里程碑可落、零核心触碰）**：只落 §5.1 的 **A 臂**（直链臂）——不解密、不引入 `media_stream_transform`（连默认恒等也不落），接入轨四步原样成立；前提是 L5 证实 A 臂为主（§8.5-2）。
- **第二段（后续里程碑、契约演进专项）**：B 臂解密（`stodownload`+键）随专项落地——届时 Lead 裁决 A 案 trait 方法（或等价组合式）及其两处核心落点的修改豁免；若第一段之后 L5 证实真实面以 B 臂为主，第一段成果的发布口径（是否入版、能力声明取值）按 §11 决策点 5 由 Lead 依证据裁决，不夸大。

### 5.4 地址时效与轮换的处理

- **成对捕获**：地址与键在同一次元数据应答内归一进同一个 `WorkMeta`——杜绝「地址来自第一次请求、键来自第二次」的错配（逐响应轮换的直接后果）。
- **过期地址**：采集与下载在同一任务运行内衔接；排队过久导致地址过期时，下载失败的处置走引擎既有重试通道，重试**重新走 `fetch_work_meta`** 换取新地址（新地址 + 新键仍成对）。引擎下载半部「失败后是否重取元数据」的通道是否存在属引擎侧事实，本设计不假设——列为 L5 验证项与 §11 决策点 5（若缺，属平台外规格缺口，上报 Lead，不在本平台内绕过）。

### 5.5 纯 Rust 单进程自证

| 红线 | 本链路的满足方式 |
|---|---|
| 无 Python / 无 sidecar / 无额外端口 | 请求面为 reqwest 直连（与 douyin 同栈）；解密为进程内纯函数；无本地代理、无 loopback 服务、无外部引擎进程 |
| 无 MITM / 不碰第三方 API | §10 决策记录三条（+研究新发现两条）全部否决；采集只发本平台自己的 HTTPS 请求 |
| 下载/文件 IO 不阻塞 UI | 解密在文件管理器的异步流上包裹（tokio 异步口径），无独立线程、无阻塞调用 |
| 日志不落凭据明文 | generalToken/Cookie/种子按 `redact` 过滤纪律；`raw_json` 留存前脱敏（§7 的 generalToken 脱敏 fixture 钉死该行为） |

## 6. 能力声明预期（CapabilityFlags）

按 API 采样面**如实**预估（能力声明不夸大——参考实现只钉死了单作品面，但本版既无 token lane 也无视频号账号登录面，故连 `single_work` 也不点亮，见表后 2026-12-16 Lead 裁决；作者列表/点赞/收藏/关注没有任何公开面参考）：

| `CapabilityFlags` 字段 | 预计口径 | 依据 |
|---|---|---|
| `supports_single_work` | `false` | URL 表保留：sph 短链 / 预览长链仍解析为 `single_work`（→ `get_feed_info` 单作品应答的链路已实现并有契约测试）；但无 token lane（ASSUMPTION-01）且无视频号账号登录面，采集在本版无法交付 → 不点亮（2026-12-16 Lead 裁决，见表后） |
| `supports_author_posts` | `false` | 无参考钉死的公开作者作品列表面（该面是桌面客户端私有面，只在 MITM/注入路线出现） |
| `supports_likes` / `supports_collections` | `false` | 同上 |
| `supports_my_likes` / `supports_my_collections` / `supports_following_selection` | `false` | 同上 |
| `requires_login_for` | `EMPTY` | 不点亮任何能力位，故无登录要求随行（未声明的 kind 无论有无登录都不会被提供）；匿名面降级为作者卡 + 封面的事实不变，但「无会话即拒绝」由适配器自身的前置门禁执行（§3.5），不再经由声明；点亮后的取值随 lane / 账号面专项重定 |

**2026-12-16 Lead 裁决**（用户裁决 + 交叉审查 S1）：无 token lane（ASSUMPTION-01——`generalToken` 来源无参考钉死，生产路径恒 `login_expired` 且零 HTTP）+ 无视频号账号登录面（账号上下文 `src-tauri/src/account/**` 的登录面仅抖音，且属冻结核心上下文）⇒ **不点亮任何能力位**（`supports_single_work` 亦为 `false`，`requires_login_for = EMPTY`）。两项各自独立构成阻断：此时若声明 `single_work` 并附登录要求，等于许诺一个「登录后可用」却不存在的路径——重登 CTA 只会把用户引向抖音登录面（死路），违背「能力声明不夸大」。**URL 表保留**：身份半部不变、无需数据面，粘贴链接仍解析为精确目标，J1 预览如实答 `login_expired`（§3.5 已知残留）。**点亮前置** = ① token lane 定案（A 或 B lane）**且** ② 视频号账号登录面落地——② 落在冻结的 `account/**` 上下文，须用户显式豁免（§11 决策点 6）。

- **UI 预期零改动**：`src/lib/library.ts` 的 `PLATFORM_KEYS`（`wechat: "library.browse.platform.wechat"`）与 `src/locales/{zh-CN,en-US}.json` 的 `library.browse.platform.wechat`（`视频号` / `Channels`）均已预置——`PlatformId::new("wechat")` 与 UI 键一致，无需任何前端改动。
- **裁剪覆盖（复用既有通用套件，不新增前端测试）**：能力声明如何驱动 UI 选项裁剪由 `tests/platform_contract.rs` 的 `capability_declaration_drives_option_trimming`（通用裁剪断言——接入轨第三步字面引用的契约套件，lineage 见 §8.3）既有覆盖；wechat 侧只补 Rust 声明断言 `capability_declaration_is_honest_about_the_gated_face`（§8.3；断言全 false 门禁面——原名 `capabilities_declare_single_work_only`，随 2026-12-16 裁决改名并改断言）——两者合成即「少的能力自动消失」的反向验证，**不新增前端测试文件、不触碰 `src/**`**，与 §8.4 清单一致。

## 7. fixture 契约集采样计划

脱敏口径沿用 **synthetic-but-field-faithful** 先例（`tests/fixtures/README.md` + douyin fixtures：结构/字段名/类型与真实响应一致，值全部脱敏合成；不提交真实用户标识、真实媒体 URL、Cookie/Token 明文）：

| fixture | 采样面 | 钉死的契约行为 |
|---|---|---|
| `tests/fixtures/wechat/feed_video_h264.json` | 授权态单作品视频应答（h264/h265 双档） | 归一优先序 h264 → 基础 → h265；体内携带合成 `generalToken` 键，钉死 raw_json **审计脱敏**（douyin `detail_video_clean.json` 的 msToken 先例） |
| `tests/fixtures/wechat/feed_video_h265_only.json` | 仅 h265 档 | 编码回退臂 |
| `tests/fixtures/wechat/feed_gallery.json` | 图集应答（`picInfo[]` + `bgmInfo.bgmUrl`） | 图集 position 顺序 + 原声音轨 |
| `tests/fixtures/wechat/feed_anonymous_degraded.json` | 匿名降级应答（只有作者卡/封面） | 降级面 → `LoginExpired` 翻译 |
| `tests/fixtures/wechat/feed_token_expired.json` | token 失效拒绝应答 | `LoginExpired`（拒绝面形状按 ASSUMPTION-03 采样，L5 校正） |
| `tests/fixtures/wechat/feed_error_rate_limited.json` | 限流应答 | `RateLimited`（含 `retry_after` 若有） |
| `tests/fixtures/wechat/feed_error_not_found.json` | 链接失效应答 | `TargetNotFound` |
| `tests/fixtures/wechat/tls/` | mock 后端 TLS 身份 | SANs 覆盖 `channels.weixin.qq.com` 与 `weixin.qq.com`（适配器端点为 https 常量，套件 DNS override 走真实 TLS 握手——douyin/tls 先例，openssl 重生成命令见根 `tests/fixtures/README.md` 的 douyin/tls 段 L90–101） |
| `tests/fixtures/wechat_sph_share.json` | 分享文案 + 短链 302 展开链 | 短链展开（`{{port}}` 替换先例） |
| `tests/fixtures/golden/wechat/decrypt_isaac64.json` | Isaac64 金标向量（种子 → 密钥流前缀/解密前缀） | 逐字节一致性（独立参考实现生成、人工复核后入库——golden 规则：改行为改金标须同提交说明理由） |
| （B 臂专项时）加密样本**不落独立 fixture，测试内合成**：测试确定性生成明文 → 用同一 Isaac64 密钥流加密前缀，得出 mock 后端供出的「密文」 | 变换回读后与测试内明文逐字节相等（round-trip 断言），密钥流本身的字节正确性由金标向量独立钉死——两者合成即钉住「包流 + 偏移再生」，无需第三个样本文件 |

fixture 说明的先例位置：根 `tests/fixtures/README.md`（目录结构图 + golden 规则 + openssl 命令）与 `tests/fixtures/golden/sign/README.md`——**douyin/ 子目录没有 README**；若为 wechat/ 目录建 README（`tests/fixtures/wechat/README.md`），属新约定（douyin 目录无 README 先例可循，按根 README 口径自建），非照抄先例。**真实链路验证留 L5 冒烟（Lead 串行窗口），契约测试不依赖真实平台**（M5 派发纪律）。

## 8. 实现拆解（按接入轨四步）

接入轨四步权威定义：`src-tauri/src/platform/mod.rs` 头注释（新模块 / 注册表登记 / 契约测试 / 核心零改动）。后续实现任务的每一步如下，均可机械执行：

### 8.1 第一步：新模块 `src-tauri/src/platform/wechat/`

| 模块 | 职责 | 对应契约测试 |
|---|---|---|
| `mod.rs` | 适配器（`PlatformAdapter` 完整实现 + §6 能力声明 + `[wechat]` 缺段时的构造失败→不注册决策） | `tests/wechat_work_meta.rs`（能力行 + 注册路由行） |
| `url.rs` | URL 识别（§3.1：短链 302 展开 + 预览长链 + 分享文案夹带提取） | `tests/wechat_url_parser.rs` |
| `meta.rs` | 请求面（§3.2 端点/参数/归一 + §3.5 错误翻译 + ASSUMPTION 台账注释——`douyin/list.rs` 模块注释同构） | `tests/wechat_work_meta.rs` |
| `token.rs` | TokenSource 缝（§3.3：A/B 两 lane 的端口定义，L5 前留实现空位） | 缝的行为表测试（缺 lane = 显式 `LoginExpired`，不静默匿名） |
| `decrypt.rs` | Isaac64 前缀异或（§5.2 纯函数） | `tests/wechat_decrypt.rs` |
| `config.rs` | `[wechat]` loader（§4：镜像 douyin 查找顺序 + 显式报错 + 缺段行为测试） | 缺段/缺键/类型错三测试（douyin config.rs 测试集同构） |

`PlatformId::new("wechat")` 与 UI 预置键一致（§6）。**零新依赖**（无签名引擎需求、Isaac64 纯手写、HTTP 栈既有）——若实现中发现需要新依赖即停，走 R1–R4。

### 8.2 第二步：注册表登记

`src-tauri/src/app/mod.rs` registry 接线处（douyin 注册行旁）加注册行 + import——存量文件唯一允许改动点。与 `platform/mod.rs` 头注释 L203–206 的 wiring 澄清一致：AdapterRegistry **定义**在 mod.rs，而注册**调用**落在外侧构建注册表的接线处（「nothing is registered yet; the first real adapter adds its `register` call in the wiring that builds the app's registry」）——头注释「AdapterRegistry 所在文件」的字面与本步骤的 app/mod.rs 接线口径以此调和。`sign_config.toml` 新增 `[wechat]` 段。**按 §5.3 推荐拆分**：本里程碑只落第一段（A 臂直链、零核心触碰）；第二段（B 臂解密）属后续契约演进专项，其核心落点（`storage/download/` 变换包裹处 + `core/acquisition/pipeline.rs` ~L587 候选流出点）须专项豁免后动工。

### 8.3 第三步：契约测试全绿（fixture 驱动，不依赖真实平台）

契约套件口径的 lineage：`tests/platform_contract.rs` 头注释（「passing it is on-rail step 3 (context map: 新平台接入轨)」）是接入轨第三步的字面引用套件。模式照 douyin 系列先例（`tests/douyin_work_meta.rs` / `douyin_url_parser.rs` 头注释即方法论：mock HTTP + reqwest DNS override + `no_proxy()` + 真实签名引擎——视频号无签名引擎，该槽位由 `_rid` 生成与解密变换承担）。场景 | 测试名 预填：

- `tests/wechat_url_parser.rs`：`recognition_table_covers_the_link_shapes`；`sph_short_link_fixture_expands_to_target_within_one_second`；`short_link_error_modes_are_named_errors`；`short_link_redirect_loops_are_capped_with_a_named_error`；`short_link_transport_failures_are_retryable_network_errors`；`registry_routes_wrapped_share_text_to_the_wechat_adapter`。
- `tests/wechat_work_meta.rs`：`single_work_video_prefers_h264_then_base_then_h265`；`gallery_normalizes_picinfo_positions_and_bgm_audio`；`missing_session_refuses_up_front_with_login_expired`；`anonymous_degraded_answer_maps_to_login_expired`；`expired_token_maps_to_login_expired`；`rate_limited_maps_with_retry_after`；`dead_link_maps_to_target_not_found`；`audit_scrubs_general_token_from_raw_json`；`capability_declaration_is_honest_about_the_gated_face`（断言全 false 门禁面；原名 `capabilities_declare_single_work_only`）。
- `tests/wechat_decrypt.rs`：`keystream_matches_the_reference_vectors`（金标）；`prefix_window_applies_only_to_the_encrypted_prefix`；`file_shorter_than_the_window_transforms_fully`；`bytes_past_the_window_pass_through_unchanged`；`resumed_offset_inside_the_window_regenerates_the_keystream_from_the_seed`；（§5.3 第二段 B 臂专项时）`stream_transform_decrypts_the_mock_encrypted_prefix`。

### 8.4 第四步：核心零改动（diff 审查自查清单预填）

- 新增仅限：`src-tauri/src/platform/wechat/**`、`src-tauri/tests/wechat_*.rs`、`src-tauri/tests/fixtures/wechat/**`、`tests/fixtures/wechat_sph_share.json`、`tests/fixtures/golden/wechat/**`。
- 存量改动仅限：`sign_config.toml`（新增 `[wechat]` 段）、`src-tauri/src/app/mod.rs`（注册行 + import）、`CHANGELOG.md`（`[Unreleased]` 段）。
- 禁改（= 架构违规即停，M5 冻结边界）：`src-tauri/src/core/**`、`src-tauri/src/storage/**`、`src-tauri/src/ui/**`、`src-tauri/src/account/**`、`src-tauri/src/platform/douyin/**`（只读）、`src-tauri/src/platform/tiktok/**`、`src-tauri/src/platform/mod.rs` 与 `src-tauri/src/platform/contract.rs`（契约层存量）、`src/**`、`src/locales/**`、`docs/**`。
- 条件式条目（**默认不在允许集内**，仅在 Lead 显式裁决的专项展开；与上一条禁改清单不矛盾——条件不成立时禁改全部生效）：
  - 若 Lead 裁决 §5.3 第二段 B 臂契约演进专项（A 案 trait 方法）：`src-tauri/src/platform/mod.rs`（trait 默认方法）+ `src-tauri/src/storage/download/`（变换包裹处）+ `src-tauri/src/core/acquisition/pipeline.rs`（~L587 候选流出点）——**三处落点均跨核心四上下文，属先推翻级，须专项豁免令**；
  - 若 Lead 改裁 §5.3 B 案（`MediaResource` 加契约字段）：`src-tauri/src/platform/contract.rs` + 所有构造 `MediaResource` 的适配器（douyin 只读红线被触碰——同样先推翻级）。
- 自查命令：`git diff --stat main...HEAD` 逐文件对照上表；`git diff main...HEAD -- src-tauri/src/core src-tauri/src/storage src-tauri/src/ui src-tauri/src/account src` 输出必须为空。

### 8.5 L5 验证清单（ASSUMPTION 台账的出口）

1. 登录会话下 generalToken 的真实来源与换取端点（TokenSource Lane A/B 定案）。
2. 授权态 `videoUrl` 是直链（A 臂）还是 `stodownload`+键（B 臂）；B 臂时 finder-preview 应答的键字段名。
3. sph 短链 302 落点与跳数。
4. 标题/封面/发布时间字段名（§3.2 表）。
5. 限流/token 失效/付费信号的真实拒绝形状（§3.5 表）。
6. `[wechat]` 参数漂移（页面改版后 Referer 场景参数是否变化）。
7. 引擎下载半部「地址过期 → 重取 meta」通道是否存在（§5.4）。
8. AdapterSession 形状与凭据形态是否匹配（§3.3 / §11 决策点 2）。

## 9. ASSUMPTION 台账

沿用 `douyin/list.rs` 的 ASSUMPTION 纪律：参考实现未钉死的端点行为显式标记、验收为 mock 契约驱动、真实链路 L5 验证：

| # | 未钉死的行为 | 设计处置 | L5 出口 |
|---|---|---|---|
| 01 | 登录会话换取 generalToken 与 exportId（eid）的端点/调用面（两凭据同源；元宝链里 eid 出自其解析应答，本链的会话内来源未钉死） | TokenSource 缝隔离（§3.3），A/B 两 lane 可替换 | §8.5-1 |
| 02 | sph 短链 302 落点 | 按 douyin 短链四类子因展开归类，落点外即 `UnsupportedLink` | §8.5-3 |
| 03 | token 失效/限流/付费/加密键字段的拒绝面形状 | §3.5 翻译表 + §5.1 B 臂按参考最接近形状采样 | §8.5-2/5 |
| 04 | 标题/封面/发布时间的字段名 | §3.2 归一表按参考实现的字段优先序，缺则 `None` | §8.5-4 |
| 05 | 同一作品是否有多个 sph 短码（判重口径） | `work_id` = URL 短码；多码情况 L5 观察后定 | §8.5-1 |

## 10. 外部引擎路线不采用（决策记录——只记录，绝不实现）

> 结论只记录于本节，任何实现痕迹 = 打回。共同否决基线：AGENTS.md「纯 Rust 单进程：无 Python、无 sidecar、无额外端口」与 [tech-stack-decision.md](tech-stack-decision.md)「为什么纯 Rust 而非 Rust + Python Sidecar」的对比表。

### 10.1 MITM 代理路线（否决）

以本地 HTTPS 代理 + 系统 CA 信任拦截**微信桌面客户端**流量（objectDesc 面）获取地址与 `decodeKey`（lecepin/WeChatVideoDownloader 路线）。否决：代理是第二进程 + loopback 端口（单进程红线）；需向系统信任库植入根证书（爆炸半径远超应用本体）；拦截第三方进程流量违背「静默无干扰」设计立场；旗舰实现已于 2024-05 归档删码（上游已弃）。

### 10.2 TikHub 第三方 API 路线（否决）

经付费第三方聚合 API 换取元数据。否决：不碰付费第三方（AGENTS.md 不做清单 + 任务红线）；按作品计费与「增量是默认」的批量口径经济性冲突；用户采集目标与凭据离开本机，与本地优先的收藏器定位冲突；可用性与定价受制于人。

### 10.3 yt-dlp 路线（否决）

内嵌或外调 yt-dlp。否决：yt-dlp 是 Python 程序——引入即引入 Python 运行时或 sidecar 进程（AGENTS.md Do-not 第一条）；安装包体积与双进程成本正是技术选型已否决的混合架构（~40MB/双进程）；平台正确性变成外部项目发布周期的函数（extractor 翻修即坏）。

### 10.4 研究中新发现的同类路线（同样否决，一并记录）

- **腾讯元宝代理路线**（ucmao/sph_resolver 的换 token 方式）：借元宝个人账号 Cookie 调 `yuanbao.tencent.com` 内部接口铸 generalToken。否决：非视频号官方面的第三方代理（另一产品的未文档化内部 API）、用户须另持该产品账号、ToS 脆弱、采集目标经手第三方服务。
- **微信客户端 JS 注入路线**（ltaoo/wx_channels_download 同族；逆向记录中 `WeixinJSBridge` 钩子的来源）：注入/驱动微信客户端内嵌渲染器完成调用。否决：仪表化第三方应用进程——本应用的正确性依赖微信客户端在场的内部实现（外部引擎的另一种形态），违背平台插件层的隔离承诺与静默立场。

## 11. 开放决策点（需 Lead 裁决，不自行绕过）

1. **解密计划跨边界**（§5.3）：三案备选，推荐拆分——本里程碑先落 A 臂（直链、零核心触碰），B 臂解密随后续里程碑的契约演进专项落 A 案 trait 方法（修正后的签名含 `inner`/`start_offset` 参数；两处核心落点：`storage/download/` 变换包裹处 + `core/acquisition/pipeline.rs` ~L587 候选流出点）；A/B 案均超出接入轨「存量只动注册行」的允许集、且 A 案落点跨核心四上下文（先推翻级），须专项豁免后动工。
2. **AdapterSession 形状**（§3.3）：若 L5 证实凭据是 generalToken 而无 Cookie 面，会话供给契约（现为 Cookie header 值）需要加法演进或经 TokenSource 缝内化——实现任务前定案。
3. **`SignFailure` 桶的语义拉伸**（§3.5）：视频号无签名，answered-but-unusable 沿用 douyin 的「签名失败」可重试桶是为喂同一重试环；确认或留待未来契约变体。
4. **引擎侧地址时效通道**（§5.4 / §8.5-7）：下载失败重试是否重取元数据属引擎事实；若缺，属平台外规格缺口，由 Lead 决定引擎侧处置。
5. **B 臂无键可取时的能力口径**（§5.1）：若 L5 证实加密地址无键，受影响的是能力声明取值（如实降级），不是绕过手段——届时按证据改 §6 表。
6. **能力位点亮前置**（§6）：token lane 定案 + 视频号账号登录面；后者跨冻结核心上下文（`account/**`），须用户豁免。两项齐备前能力声明保持全 false（`supports_single_work` 亦为 `false`、`requires_login_for = EMPTY`），URL 表保留，J1 预览如实答 `login_expired`（§3.5 已知残留）。

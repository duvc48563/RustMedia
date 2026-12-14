# RustMedia — Symedia 的 Rust 重写

用 Rust 重写 [Symedia](https://github.com/shenxianmq/symedia)（115 网盘媒体库自动化工具）核心后端，前端页面沿用原版编译产物，由一个进程同时提供页面和 `/api/v1` 接口。

> **这是非官方项目，与原程序作者无任何关系，也未获得其授权。** 详见下方[声明](#声明)。

## 功能

| 模块 | 说明 |
|---|---|
| 链接同步 | 115 / 123 / 189 / 阿里云盘 / 光鸭 / 夸克 → 本地 Strm 或软链接；`cloud` / `cd2` / `local` 三种 Strm 模式 |
| 归档刮削 | 文件名解析 → TMDB / 豆瓣检索 → 重命名、建目录、写 NFO 与图片；支持电影/剧集分类规则、元数据权重打分 |
| CloudDrive2 | 通过 gRPC（`proto/clouddrive.proto`）列目录、建目录、移动文件 |
| 媒体服务器 | Emby 库刷新、剧集/季/电影 NFO 生成、海报/背景/logo 等图片下载 |
| 监控 | 实时 inotify 与定时扫描两种模式，可配置扫描间隔 |
| 封面合成 | 动态/静态封面模板，JPEG/PNG/WebP 解码 + 文字栅格化 + 逐像素合成 |
| 通知 | Telegram、企业微信（含应用消息与 Webhook）、115 生活事件 |
| 其他 | 115 扫码登录、离线下载任务、Cookie 校验、DNS over HTTPS、系统占用 SSE、日志 SSE、JWT + TOTP 双因素登录 |

当前版本约 2 万行 Rust（`src/` 20 206 行 + `vendor/driver115` 583 行），232 个 HTTP 路由，`cargo test` 覆盖配置归一化、文件名解析、NFO、豆瓣/TMDB 解析等纯逻辑。

## 截图

| 登录 | 仪表盘 |
|---|---|
| ![登录](shots/login.png) | ![仪表盘](shots/dashboard.png) |

## 快速开始

### 编译

```bash
# 依赖：Rust 1.99+（本地开发用 1.99.1 通过）、protobuf 编译器（build.rs 会编译 proto/clouddrive.proto）
cargo build --release
```

`build.rs` 会用 `tonic-prost-build` 编译 `proto/clouddrive.proto`，需要系统里有 `protoc`。

### 配置

首次启动会自动生成默认配置。仓库只提供脱敏样例：

```bash
mkdir -p config
cp config/config.example.yaml config/config.yaml
$EDITOR config/config.yaml   # 填 Emby 地址、115 Cookie、TMDB Key 等
```

配置读取顺序为 `$SYMEDIA_HOME/config/config.yaml`，未设置 `SYMEDIA_HOME` 时用当前目录。`config/.secret_key` 首次启动自动生成（48 随机字节），**不要提交进仓库**。

### 运行

```bash
SYMEDIA_HOME=$PWD PORT=18095 ./target/release/symedia --serve
# 打开 http://127.0.0.1:18095/ ，默认账号 admin / admin（首次登录后请立刻修改）
```

`--serve` 表示监听所有网卡、不开浏览器窗口；不带参数时只绑定本机并尝试打开页面。

### Docker

```bash
docker build -t rustmedia .
docker run -d --name rustmedia \
  -p 8095:18095 -p 18095:18095 \
  -v $PWD/config:/config -v $PWD/logs:/logs \
  -v /你的网盘挂载目录:/mnt:rslave \
  rustmedia
```

镜像内前端静态文件随二进制一起发布；`8095` 是原版页面端口，这里同样由同一个进程提供。

## 目录结构

```
src/
  main.rs          启动、参数、静态文件定位
  server.rs        全部 HTTP 路由（/api/v1）
  config.rs        配置模型、默认值合并、列表项归一化
  auth.rs          JWT、TOTP、SSE 票据
  sync.rs          Strm / 软链接同步
  archive.rs       归档刮削主流程
  metaparse.rs     文件名解析
  media.rs         媒体分类与元数据权重
  scraper/         TMDB、豆瓣
  nfo.rs           NFO 生成
  emby.rs          Emby 交互
  cd2.rs           CloudDrive2 gRPC 客户端
  cover/           封面合成（动态/静态模板）
  integrations.rs  Telegram / 企业微信 / HDHive 等
  monitor.rs       实时监控与定时扫描
  discover.rs      豆瓣片单导入
  sysmon.rs        系统占用采集
vendor/driver115/  纯 Rust 的 115.com 客户端（独立 crate，MIT）
proto/             CloudDrive2 的 proto 定义
public/            前端静态资源（原版编译产物，仅作界面使用）
shots/             截图
MECHANICS.md       行为清单与逆向依据（配置项、接口、字段来源逐条标注）
mechanics.json     同上，结构化版本，便于脚本比对
```

## 与原版的差异

- 只实现了后端与页面托管，**原版的部分功能尚未实现**（清单见 `MECHANICS.md`「本版本未实现」一节）。
- 前端沿用原版编译产物，因此页面上的文案、字段名与接口路径必须和原版保持一致；改接口会直接破坏界面。
- 已用同一份配置对原版与 Rust 版逐接口比对状态码与响应键，细节与实测数据在 `MECHANICS.md`。

## 声明

1. **非官方**：本项目是对 Symedia 的行为重写，出于互操作与学习目的，不代表原作者，也不受其支持。
2. **版权**：`public/` 下的前端静态资源、`MECHANICS.md` 中引用的原程序接口与配置命名，版权归原项目作者所有；本仓库不主张对其拥有任何权利，也未随附任何商业授权。若原作者认为此处再分发不妥，请开 issue，我会移除相关文件。
3. **无担保**：软件按 MIT 协议「按原样」提供，使用本程序操作网盘、媒体库、删除文件的后果由使用者自行承担。上线前请先在测试库上验证归档规则，尤其是 `delete_empty_folder`、`version_control`、`transfer_type: move` 这类会改动源文件的开关。
4. **凭据**：仓库内不含任何真实账号、Cookie、令牌。`config/config.example.yaml` 只有占位值；请勿把自己填写后的 `config/config.yaml`、`config/.secret_key`、`logs/` 提交上来（`.gitignore` 已排除）。

## 许可

代码以 [MIT](LICENSE) 协议发布。`vendor/driver115` 为其自身 MIT 协议的独立 crate；`public/` 前端资源不在此许可范围内，见上方声明第 2 条。

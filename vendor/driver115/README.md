# driver115

115.com 网盘的纯 Rust 客户端，从 115driver 的 Rust 重写版中拆出。

**只用 cookie 鉴权，不依赖 Python、不依赖 p115client、不需要 OAuth App。**

## 能力

| 功能 | 说明 |
|---|---|
| 列目录 | `proapi` 优先、`webapi` 兜底，`cid="0"` 为根目录 |
| 列文件 | `list_files` 连文件一起列（含大小、pickcode） |
| 按路径找文件 | `resolve_path("/媒体库/电影/片.mkv")` → 条目 |
| **下载直链** | `download_url(pickcode, ua)`：`proapi` 封包为主、`webapi` 兜底，不限文件大小 |
| 网盘内搜索 | `webapi/files/search` |
| 分享 | 解析分享链接、快照、转存（`webapi/share/snap` / `share/receive`） |
| 离线下载 | 添加任务（lixian 接口）、任务列表、删除、目标文件夹 |
| 批量操作 | 移动、删除（进回收站） |
| 扫码登录 | 15 种客户端（含微信/支付宝/抖音小程序），二维码 PNG base64、轮询状态、POST `login/qrcode/` 换 cookie |
| 账号信息 | `user_info()` 昵称/VIP/空间；`uid_from_cookie` / `user_id_from_cookie` 从 cookie 取 uid |
| 空间/配额 | `index_info` 空间+VIP+昵称、`user_space_info`、`upload_quota`、`dl_quota`、`vip_limit` |
| 云下载 | `offline_list` 分页/状态筛选、`offline_count`、`offline_task_add/del`、`offline_clear`、`offline_pause/resume/restart`、`offline_quota`、`offline_downpath` |
| 回收站 | `recyclebin_list/info/revert/clean/clear_all`（彻底删除用 `rb/clean` + 安全密钥） |
| 分享管理 | `share_send` 创建、`share_list` 我的分享、`share_cancel` 取消 |
| 文件操作 | `rename_files`、`copy_files`、`mkdir`、`file_info`、`export_dir`/`export_dir_status` |
| 播放/签到 | `video_play`、`video_def_set`、`points_sign_info`、`points_sign`、`points_balance` |
| **秒传 / 普通上传** | 115 私有签名完整移植：`sig`/`token`/`k_ec` + AES-128-CBC + CRC32 + LZ4 + OSS 回调 |

压缩包密码、分享码解析、文件大小格式化等辅助函数也都在内。

## 用法

```rust
use driver115::Client;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // 直接从 115driver 的 config.yaml 读取 settings_115[0]
    let client = Client::from_yaml("/path/to/config.yaml")?;

    // 或者手动给 cookie
    // let client = Client::new("UID=...; CID=...; SEID=...");

    let dirs = driver115::driver::list_dirs(&client, "0").await?;
    for d in dirs {
        println!("{}  {}", d.id, d.name);
    }
    Ok(())
}
```

取直链也一样。传 `None` 会拿 `f=1` 的链，下载时保持同一个 UA 即可：

```rust
let item = driver115::driver::resolve_path(&client, "/媒体库/电影/片.mkv").await?;
let url = driver115::driver::download_url(&client, item.pickcode.as_deref().unwrap(), None).await?;
println!("{url}");
```

**注意**：115 的直链有 `f=1` / `f=3` 两种，由**请求时的 UA** 决定，不是接口决定的。

- `f=1`（传 `None`，即空 UA）：下载时带同一个 UA 就够。
- `f=3`（传浏览器类 UA）：除了 UA，还必须带上 `proapi` 302 跳转后 `dl302`
  中转下发的那枚 cookie，否则 CDN 回 403 `no cookie`。

要 `f=3` 就用 `download_url_with_cookie`，它把 cookie 一并返回：

```rust
let (url, cookie) = driver115::driver::download_url_with_cookie(&client, pickcode, Some(ua)).await?;
// 下载时: User-Agent: <同一个 ua>, Cookie: <cookie>
```

更完整的调用示例见 `examples/list.rs`、`examples/download.rs`、`examples/dltest.rs`。

## 账号信息

```rust
let v = driver::user_info(&client).await?;   // my.115.com/?ct=ajax&ac=nav
println!("{} {} vip={} 到期={}", v["uid"], v["user_name"],
         v["vip"]["is_vip"], v["vip"]["expire_text"]);

let ck = driver::cookie(&client)?;
let uid = driver::user_id_from_cookie(&ck);  // UID=1234567_A1_xxx -> "1234567"
```

昵称、头像、VIP 到期只在 `my.115.com/?ct=ajax&ac=nav` 里；`webapi.115.com/user/info`
返回的是脱敏手机号，本库把它放在 `phone`。`vip` 结构为
`{is_vip, forever, expire, expire_text, days_left, level_mask}`，`expire` 是时间戳。
`user_id` 取不到时用 cookie 的 UID 数字前缀兜底，`check()` 也会带上 `uid`。

## 空间 / VIP / 配额

```rust
let v = driver::index_info(&client, 0).await?;          // files/index_info + user/info
println!("{} {} {}", v["uid"], v["user_name"], v["vip"]["is_vip"]);
println!("{} / {}", v["space"]["all_use"]["text"], v["space"]["all_total"]["text"]);

driver::user_space_info(&client).await?;   // proapi/{app}/user/space_info（简略）
driver::upload_quota(&client).await?;      // uplb getuploadquota.php
driver::dl_quota(&client).await?;          // 免登录下载流量（分享直链每日额度）
driver::vip_limit(&client, 2).await?;      // user/vip_limit?feature=2
```

`index_info` 把 `space_info.all_total / all_use / all_remain` 归一化成 `{bytes, text}` 并算出
`used_percent`；VIP 各端字段名不一致，`vip.raw` 里保留了 `vip` / `vip_info` / `is_vip` / `vip_level` / `vip_expire` 原值。

## 云下载（离线任务）

老的 `115.com/web/lixian` 接口只够提交和粗列，115 现在走 `clouddownload.115.com/?ac=...`，本库两套都留了：

```rust
let q = driver::offline_quota(&client).await?;                    // ?ac=get_quota_info + package_array
let list = driver::offline_list(&client, 1, 30, 0).await?;         // ?ac=task_lists  page/page_size/stat
driver::offline_count(&client).await?;                             // ?ac=task_count
driver::offline_task_add(&client, "magnet:?xt=urn:btih:...", "0", "").await?;
driver::offline_pause(&client, "info_hash").await?;                // 还有 resume / restart
driver::offline_task_del(&client, &["hash1", "hash2"], false).await?;
driver::offline_clear(&client, 1).await?;                          // 0 已完成 1 全部 2 失败 3 进行中
driver::offline_downpath(&client, 1150).await?;                    // 默认保存目录
```

`stat` 取值：<=0 全部、1-9 已失败、10-11 已完成、12 进行中。

`offline_quota` 返回 `{"quota": {quota, total}, "packages": {packages: [...]}}`，
`quota`/`total` 就是当前云下载可用配额与总量。

回收站的实际用法（已用真实账号验证）：

```rust
let rb = driver::recyclebin_list(&client, 7, 0, 50).await?;
// 条目字段: {cid, dtime, file_name, file_size, id, parent_name, status, type}
// 这里的 id 就是 revert / clean 要传的 rid
let rid = rb["data"][0]["id"].as_str().unwrap_or_default();
driver::recyclebin_revert(&client, &[rid]).await?;            // 还原
driver::recyclebin_clean(&client, &[rid], "159357").await?;   // 彻底删除，密码是 115 安全密钥
```

两个实测踩到的坑：`delete_files` 之后立刻 `recyclebin_revert` 会返回
「还原操作尚未执行完成，请稍后再试」，隔几秒再操作；`recyclebin_clean` 的密码是账号的
115 安全密钥（6 位数字），跟登录密码不是一回事。

## 写操作实测结论

全部用真实账号跑过一遍（临时目录 + 临时文件，跑完彻底清空）：

| 接口 | 结果 |
|---|---|
| `mkdir` | 成功，顶层直接给 `cid` / `file_id` |
| `rename_files` | 成功，返回 `{"data":{"<fid>":"新名字"}}`，字段是 `files_new_name[{fid}]` |
| `copy_files`（文件） | 成功，`fid[{i}]` + `pid`；副本出现在目标目录 |
| `copy_files`（目录） | 复制到**子目录**成功；复制到根目录（`pid=0`）返回 `state:true` 但**不产生副本**，115 静默忽略，需要指定非 0 的 pid |
| `share_send` | 成功，返回 `data.share_code` / `receive_code` / `share_command`；空目录会被拒（"不允许分享空文件夹"） |
| `share_cancel` | 成功，`share_code` + `action=cancel` |
| `delete_files` + `recyclebin_revert` | 见上文竞态提示 |
| `recyclebin_clean` | 成功，需要 6 位安全密钥 |
| `points_sign` | 需要签名才能过：`token = sha1("{uid}-Points_Sign@#115-{ts}")`、`token_time = ts`，库内已自动计算 |

`points_sign` 的坑值得记一下：不带 `token` 直接 POST 会返回「参数错误」，而不是「已签到」，
所以"签到失败"不一定是没资格，可能是缺签名。

## 性能

和 Python 的 [p115client](https://pypi.org/project/p115client/) 做过一轮同机对比
（同一账号、同一网络、串行 + 间隔 ≥1.1s，未触发风控）。完整数据与复现脚本见
[`bench/RESULTS.md`](https://github.com/dydydd/driver115/blob/main/bench/RESULTS.md)、[`bench/OPT.md`](https://github.com/dydydd/driver115/blob/main/bench/OPT.md)、
[`bench/DL.md`](https://github.com/dydydd/driver115/blob/main/bench/DL.md)。

环境：Rust 1.99.1（`--release`）+ reqwest/rustls；Python 3.12.16 + p115client 0.0.9 +
orjson + pycryptodome。

### 端到端与内存

| 场景 | driver115 | p115client | 结论 |
|---|---|---|---|
| 冷启动 + 1 次列根目录 | 373 ms | 700 ms | Rust 快 1.9× |
| 列根目录（进程内预热，12 轮 p50） | 108.6 ms | 114.5 ms | 打平 |
| 列 55 项目录（进程内预热 p50） | 130–161 ms | 129–160 ms | 打平 |
| 峰值 RSS（列一次目录） | 7.8 MiB | 44.0 MiB | Rust 省 5.6× |
| 取直链（2.6 GB 文件，5 轮 p50） | 493 ms | ~810 ms | Rust 快 1.6× |

启动差距几乎全在 `import p115client`（≈249 ms）上；常驻进程里这条差距消失。
网络请求本身两边持平——115 服务端抖动（80–470 ms）远大于语言差异。

### 纯 CPU 微基准（p50，同输入）

| 算子 | driver115 | p115client | 对比 |
|---|---|---|---|
| `rsa_encrypt`(34 B) | 39.8 µs | 39.3 µs | 打平 |
| `rsa_decrypt`(服务端 1196 B) | 277.9 µs | 342.9 µs | Rust 1.23× |
| AES-CBC 加密(16 KiB) | 14.1 µs | 28.6 µs | Rust 2.0× |
| AES-CBC 解密(16 KiB) | 3.3 µs | 29.6 µs | **Rust 9.0×** |
| AES-CBC 解密(1 MiB) | 218.6 µs | 1406.5 µs | **Rust 6.4×** |
| `crc32`(1 MiB) | 30.3 µs | 219.1 µs | **Rust 7.2×** |
| `sha1`(1 MiB) | 452 µs | 460 µs | 打平 |
| `md5` + hex(115 B，签名用) | 170 ns | 361 ns | Rust 2.1× |
| JSON 解析(真实 55 项目录, 36 KB) | 65.7 µs | 89.6 µs (orjson) | Rust 1.35× |
| 秒传签名流水线(100 MiB: sha1+crc32+lz4) | 58.9 ms | 76.5 ms | Rust 1.30× |

RSA 封包两边打平（Python 的 `pow(m,e,n)` 走 CPython 内置 C 大整数），
而它在整条取直链链路里只占 0.5 ms / 450 ms = **0.1%**，语言差异在这条路径上等于零。

AES 解密的 6–9× 已排除常见误判：`have_aes_ni()` 为 1、装不装 `cffi` 结果不变。
差异来自 CBC 解密的实现方式——pycryptodome 约 0.75 GB/s，Rust 的 `aes` crate
能吃满 AES-NI 多流水线到 4.8 GB/s。只在传大文件时有感。

MD5 与 JSON 两项曾一度落后，原因是 `format!("{:x}")` 占 MD5 耗时的 64%、
以及先把响应解析成 `serde_json::Value` 再取字段。已改为栈缓冲写 hex 和
类型化 `RawItem` + `Cow` 借用（115 会把中文转义成 `\uXXXX`，所以不能用 `&str`），
详见 [`bench/OPT.md`](https://github.com/dydydd/driver115/blob/main/bench/OPT.md)。

### 0.2.1 修掉的性能问题

`download_url` 原本先 `GET webapi/files/download`，失败才回退 proapi 封包。
但那个 GET 对 >200 MB 的文件**必然**返回 `50028 文件大小超出限制`，等于每次白付一次往返：

| | min | p50 | max | sd |
|---|---|---|---|---|
| 旧（GET 先） | 418 ms | 565 ms | 2234 ms | 686 ms |
| 新（proapi 先） | 405 ms | 493 ms | 693 ms | 97 ms |

中位数省 13%，尾部抖动从 2234 ms 降到 693 ms、标准差 686→97。详见 [`bench/DL.md`](https://github.com/dydydd/driver115/blob/main/bench/DL.md)。

## 代码结构

```
src/driver/
├── mod.rs     核心: Client/cookie、列目录、列文件、路径解析、下载直链、通用 GET/POST
├── account.rs 用户信息、uid 解析、空间容量、VIP、上传/下载配额
├── share.rs   分享链接解析、快照、转存、创建/列表/取消
├── offline.rs 老 lixian 接口 + clouddownload 云下载任务
├── manage.rs  回收站、移动/删除/搜索、重命名/复制/新建、导出目录树、播放、签到
├── qr.rs      扫码登录(15 种客户端)
└── upload.rs  秒传/上传(私有签名 + AES + LZ4 + OSS)
```

`driver::` 下的公开函数路径保持不变（各子模块 `pub use` 汇总到 `driver`），
老代码不用改。

## 扫码登录的多客户端

115 的扫码登录接口是 `/{api}/1.0/{client}/1.0/{tail}` 三段式，中间那段就是客户端标识。
本库支持下面 15 个，全部实测过 token 签发 + 二维码图 + status 轮询 + `login/qrcode/` 换 cookie：

```
web  browser  pc  android  qandroid  ios  ipad  harmony  windows  mac  linux  tv  wechatmini  alipaymini  douyinmini
```

`web` 是默认值，`wechatmini` / `alipaymini` / `douyinmini` 分别对应 115 的微信、支付宝、抖音小程序，`browser` / `pc` 分别对应 115 浏览器与 PC 客户端。

```rust
use driver115::{driver, Client};

let st = Client::new("");
let q = driver::qr_start_with(&st, "alipaymini").await?;   // 申请二维码
println!("{}", q["qrcode_url"].as_str().unwrap_or(""));      // 115.com/scan/dg-xxx
let uid = q["uid"].as_str().unwrap();
let sign = q["sign"].as_str().unwrap();

// 用户扫码确认后再轮询; confirmed=true 时 cookie 自动写回 settings_115[0]
let p = driver::qr_poll_with(&st, uid, sign, "alipaymini").await?;
```

`ipad` / `tv` / `windows` / `mac` / `linux` 的 token 响应不带 `qrcode` 跳转链接（`qrcode_url` 为空），二维码图本身正常返回。
`driver::qr_clients()` 返回全部标识；传错客户端会直接报错并列出可选值。

## 上传流程说明

```
1) POST uplb.115.com/3.0/sampleinitupload.php
   → object / accessid / host / policy / signature / callback
2) POST <host>  (multipart:
   key / policy / OSSAccessKeyId / signature /
   callback=115返回的base64串(原样透传) / file)
   → 115 回调登记, 返回 file_id 与 pickcode
```

**关键坑（已处理）**：
- 115 的 `callback` 字段本身就是 base64 字符串，再编码一次会被 OSS 拒绝
- 签名用的 `userid` 必须是 cookie 里 `UID=数字_xxx` 的**纯数字前缀**
- 响应里只有前 N 字节是 AES 密文，需宽松去 PKCS7 填充

## 下载直链的封包

`proapi.115.com/app/chrome/downurl` 收 `{"data": base64(密文)}`、也按同样的形状回一份，
用的是官方客户端内置的那对密钥，两个方向都用公钥指数，所以同样的明文总是同样的密文。
`src/cipher.rs` 是这一步的移植，`rsa_encrypt` / `rsa_decrypt` 都带测试（含一条与官方
客户端比对过的已知向量）。

请求链路有两跳，实现里都处理了：

```
POST proapi.115.com/app/chrome/downurl   (data = 封包)
  ├─ 200 → 响应 data 解包即直链
  └─ 302 → Location 指向 dl.115cdn.net/files/dl302?t=...
             └─ GET 那一跳 → 再返回一份封包 + Set-Cookie
                （这枚 path 限定 36 小时的 cookie 就是 f=3 下载要带的）
```

因为要读 302 上的 `Location` / `Set-Cookie`，这一步用的是**不自动跟随重定向**的
client（`reqwest::redirect::Policy::none()`）；用默认 client 会把它跟掉，cookie 就丢了。

`GET webapi/files/download` 只作为兜底保留：它对 >200 MB 的文件固定回
`50028 文件大小超出限制，请使用115电脑端下载`。

## 加密实现

115 所谓 "ECDH" 实际是固定 key/iv 的 AES-128-CBC。常量与算法来自
`p115cipher.make_upload_payload` 的等价 Rust 移植：

```
sig   = SHA1(userkey || hex(SHA1(userid+fileid+target+"0")) || "000000")  大写
token = MD5(MD5_SALT || f"{fileid}{filesize}{sign_key}{sign_val}{userid}{t}"
            || hex(MD5(str(int(userid)))) || appversion)
k_ec  = base64(pubkey[:15] + \x00s\x00\x00\x00 + le32(t) + pubkey[15:]
                + \x00\x01\x00\x00\x00 + le32(crc32(CRC_SALT+token)))
data  = AES-128-CBC(urlencode(sorted(payload)))
```

## 更新日志

### 0.2.1

- **修复 `download_url` 的必然失败往返**：改为 `proapi` 封包为主、`webapi` GET 兜底。
  那个 GET 对 >200 MB 的文件固定返回 `50028`，旧逻辑每次都白付一次往返
  （p50 565→493 ms，尾部 2234→693 ms，标准差 686→97 ms）。
- **新增 `download_url_with_cookie`**：返回 `(url, cookie)`。显式传浏览器 UA 时
  115 会发 `f=3` 的链，下载除 UA 外还必须带 `dl302` 中转下发的那枚 cookie；
  旧实现用默认 client 会自动跟掉 302，这枚 cookie 根本取不到，导致 403。
- **默认改用空 UA 请求**：拿到 `f=1` 的链，调用方只需保持 UA 一致即可下载，
  不再被隐性要求带 cookie。`download_url` 的签名与旧行为保持兼容。
- **JSON 解析改为类型化借用**：新增 `RawItem` / `RawId` + `Cow<str>`，
  不再先解析成 `serde_json::Value` 再取字段。真实 55 项目录 208→66 µs（3.2×），
  已快于 orjson。`Item115::parse` 的语义由单测逐字段锁定。
- **`md5_hex` 改为栈缓冲写 hex**：`format!("{:x}")` 原先占 MD5 耗时的 64%，
  签名路径 1073→581 ns（1.85×）。
- 单元测试 7 → 11 个。

## 许可

MIT


## Open API (115 开放平台)

除 cookie 驱动外, 还实现了 `proapi.115.com/open/*` 的 Open API 客户端:

```rust
use driver115::{OpenClient, OpenCreds};

// 凭证由调用方传入, 本库不内置 app_id / token
let creds = OpenCreds {
    app_id: Some(你的_app_id),
    access_token: 你的_access_token.into(),
    refresh_token: 你的_refresh_token.into(),
    ..Default::default()
};
let api = OpenClient::new(creds);
let files = api.fs_files("0", 100, 0).await?;
let hits = api.fs_search("关键词", "0", 100, 0).await?;
```

覆盖的接口:

| 分类 | 方法 |
|---|---|
| 认证 | 设备码二维码 / 扫码换 token / 刷新 token（PKCE, verifier 默认 64 个 0） |
| 文件 | 列目录 / 搜索 / 目录信息 / 移动 / 复制 / 删除 / 改名 / 下载直链 |
| 离线 | 添加 URL / 添加 BT / 任务列表 / 配额 / 删除 / 清空 |
| 回收站 | 列表 / 删除 / 还原 |
| 上传 | init / get_token |
| 其他 | 视频播放 / 字幕 / VIP 二维码 |

**没有 appid/token 也能编译和使用全部接口**: 构造 `OpenCreds::default()` 即可,
请求会发到 115 服务端并原样返回鉴权错误, 方便调试与对接自己的开放平台应用。

示例: `cargo run --example open`


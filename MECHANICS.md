# MECHANICS — Symedia (Rust 重写) 的行为清单

原程序是 Python + nginx 的容器镜像（`shenxianmq/symedia:latest`，OCI 层里 `/app` 为
PyArmor 加密的 Python 源码）。能读到的证据只有：明文 schema/默认配置、编译后的
Vue 前端（`public/assets/*.js`）和 `utils/strm.py`。逻辑按这些证据重建，
凡是只能从界面文案或默认值推断的，标注 **estimated**。

## 数据与配置

| 项 | 值 | 来源 |
|---|---|---|
| 配置文件位置 | `$SYMEDIA_HOME/config/config.yaml`（容器内 `/config`） | `core/config/schemas/GlobalSettings.py`：`ROOT_PATH/config/config.yaml` |
| 默认用户名 / 密码 | `admin` / `admin` | 同上 `GlobalSettings.username`、`password` 默认值 |
| 会话令牌 | JWT HS256，有效期 `30*60*24` 分钟（= 30 天） | `core/config/__init__.py`：`ACCESS_TOKEN_EXPIRE_MINUTES = 30 * 60 * 24` |
| 签名字典落盘 | `config/.secret_key`，首次启动生成 48 随机字节 | 同上 `_init_secret_key()` |
| 固定列表型配置 | `sync_list`、`settings_115`、`transfer_list`、`media_rule_config`、`emby_server`、`cloud_status` 等 20 项 | `core/config/DefaultConfigs.py`：`LIST_CONFIGS` |
| 列表项主键 | 缺失或重复的 `id` 自动补 UUID | 同上 `ensure_unique_list_config_ids()` |
| API 前缀 | `/api/v1` | `core/config/__init__.py`：`API_V1_URL` |
| API 端口 / 页面端口 | `18095` / `8095` | 镜像 `ENV PORT=18095 NGINX_PORT=8095` |

## 链接同步（Strm / 软链接）

| 项 | 值 | 来源 |
|---|---|---|
| Strm 文件内容（`strm_mode=cloud`） | `cloud_url + cloud_url_suffix + urlencode(去掉 strm_prefix 后的路径)` | `Symedia/utils/strm.py`：`StrmUtils.create_strm_link` |
| Strm 文件内容（`strm_mode=local`） | 源文件的本地路径原文 | 同上，`else` 分支 |
| 路径转义 | 只有 `cloud_type == "cd2"` 才做完整百分号转义 | 同上 `if self.cloud_type == "cd2": urllib.parse.quote(..., safe="")` |
| Strm 目标文件名 | 同目录，把视频扩展名换成 `.strm` | 同上 `os.path.splitext(video_name)[0] + ".strm"` |
| 已存在则跳过 | 是（除非勾选强制更新） | 同上 `if os.path.exists(strm_path): return` |
| 软链接小于阈值时改为复制 | `symlink_size`（单位 MB），`0` 表示从不复制 | 前端 `sync_config` 文案："单位为Mb,低于设定值的视频文件会直接进行复制" |
| 排除词分隔符 | `;`（`；` 会被规范化成 `;`） | `SyncConfig.validate_exclude_words` |
| 默认排除词 | 空 | `SyncConfig.exclude_words` 默认 |
| 元数据后缀默认 | `.nfo;.jpg;jpeg;.png;.svg;.ass;.srt;.sup;.mp3;.flac;.wav;.aac` | `SyncConfig.metadata_ext` |
| 定时表达式 | 纯数字=间隔分钟，或 5 段 cron | `SyncConfig.validate_cron_or_int`（`value.count(" ") == 4`） |
| 默认同步时间 | `30 2 * * *` | `SyncConfig.sync_time` |
| 默认线程数 | `2` | `SyncConfig.num_threads` |
| 同步模式取值 | `常规同步` / `快速同步(115)` / `目录树同步` / `目录树同步(123)` | 前端 `sync_task-cY0dpOAN.js` |
| 云端地址后缀自动推导 | cd2 → `/static/<url 把 :// 换 / >/False/`；alist → `/d/`；fastemby/redia → `/api/v1/drive/<名称>`；custom → `/` | 前端 `ObserverSettingsView`：`ee()` |
| 云盘根目录推断 | 媒体目录的上一级；末段是云盘文件夹名 | 前端按钮文案「一键获取根目录」+ 我的实现（**estimated**，原后端为加密代码） |

## 归档（刮削整理）

| 项 | 值 | 来源 |
|---|---|---|
| 电影默认目录规则 | `{{title}} ({{year}}) {tmdb-{{tmdbid}}}` | `MediaRuleConfig.MovieConfig.folder_naming_rule` |
| 电影默认文件规则 | `{{title}} ({{year}}) - {{videoFormat}}.{{edition}}.{{videoCodec}}.{{audioCodec}}-{{releaseGroup}}{{fileExt}}` | 前端「完整信息（推荐）」预设 `transfer_list` 的 `cl[0]` |
| 电视剧默认目录规则 | `{{title}} ({{year}}) {tmdb-{{tmdbid}}}/Season {{season}}` | 前端「片名 + 年份 + tmdbid / 季名（推荐）」预设 `vl[0]` |
| 电视剧默认文件规则 | `{{title}}.{{year}}.{{season_episode}}.第{{episode}}集.{{videoFormat}}.{{edition}}.{{videoCodec}}-{{releaseGroup}}{{fileExt}}` | 前端「完整信息（推荐）」预设 `ml[0]` |
| 命名模板变量 | `title year part season season_seq season_episode episode episode_seq videoFormat videoCodec audioCodec resourceType effect edition releaseGroup fileExt type tmdbid imdbid` | 前端变量表 `transfer_list` 的 `c` / `Do` / `Mo` |
| `edition`（特效与版本） | 来源与流媒体 + 特效，口径同 MoviePilot `MetaInfo.edition` | `app/domain/meta/metabase.py:736` |

原版 Symedia 后端 `MediaRuleConfig.py` 的默认模板（见 `mechanics.json` 的
`archive` 分组）与前端规则编辑器的推荐预设并不完全一致：后端默认的剧集目录
规则没有 `{tmdb-{{tmdbid}}}` 分组，文件规则则拆成
`{{resourceType}}.{{effect}}.{{edition}}`。本实现的后端兜底默认取前端推荐预设，
与线上配置 `reference/live-config.yaml` 实际使用的模板一致；两者差别只在
`{tmdb-}` 分组与 `{{edition}}` 是否拆开，不影响识别与刮削。
| 传输类型默认 | `move` | `TransferTask.transfer_type` |
| 元数据模式默认 | `missingOnly`（另有 `overwrite` / `skipExisting`） | `TransferTask.metadata_mode` |
| 默认下载 nfo / 封面 | `true` / `true` | `TransferTask.download_nfo / download_image` |
| 最小文件大小 | `0` MB（不限制） | `TransferTask.min_filesize` |
| 默认扫描间隔 | `60` 秒 | `TransferTask.scan_interval` |
| 移动后删除父目录 | `true` | `TransferTask.delete_dir` |
| 可识别视频后缀 | `.mp4 .mkv .ts .iso .rmvb .rm .avi .mov .mpeg .mpg .wmv .3gp .asf .m4v .flv .m2ts .tp .f4v .mka .strm` | `core/config/__init__.py`：`MEDIAEXT` |
| 字幕后缀 | `.srt .ass .ssa .sup` | 同上 `SUBTITLEEXT` |
| 元数据后缀 | `.nfo .png .jpg .jpeg .webp` | 同上 `METADATAEXT` |

### 归档与刮削重写（参考 MoviePilot）

归档（整理）子系统按 MoviePilot（https://github.com/jxxghp/MoviePilot）的
「识别 → 匹配 → 刮削 → 整理 → 元数据」链路重写，代码分层如下：

| 模块 | 职责 | MoviePilot 对应 |
|---|---|---|
| `src/metaparse.rs` | 文件名词元级联识别（片名/年份/季集/资源/编码/发布组） | `app/domain/meta/metavideo.py` |
| `src/scraper/mod.rs` | 统一 `MediaInfo` 模型、数据源调度、标题相似度择优、识别缓存 | `app/domain/context.py`、`app/chain/scraping.py` |
| `src/scraper/tmdb.rs` | TMDB 搜索/详情/季详情/图片，分级取 CN→US | `app/modules/themoviedb/` |
| `src/scraper/douban.rs` | 豆瓣搜索/详情，主海报与背景图 | `app/modules/douban/` |
| `src/nfo.rs` | 电影/剧集/季/单集 NFO 生成，图片清单与落盘规划 | `app/modules/themoviedb/scraper.py` |
| `src/archive.rs` | 归档流水线：识别 → 刮削 → 规划 → 搬运 → 落盘元数据 → 清理 → 历史 | `app/chain/transfer/` + `app/chain/scraping.py` |

流水线行为：

| 项 | 值 |
|---|---|
| 识别来源 | `src/metaparse.rs`，词元级联顺序为 part → name → year → 分辨率 → 季 → 集 → 资源类型 → 特效 → 视频编码 → 位深 → 音频编码 → 帧率 |
| 中文季集 | `第N季` / `第N集`，数字走中文数字转换（对齐 MoviePilot 的 `cn2an` smart 模式） |
| 匹配依据 | 标题相似度（归一化后最长公共子序列，阈值取 `archive_config.similarity_threshold`，默认 `0.85`）+ 年份加权 |
| 数据源顺序 | TMDB → 豆瓣（`global_settings.tmdb_api_key` / `global_settings.douban_cookie`）；两者都未配置时退回纯本地整理 |
| 识别缓存 | `ScraperHub` 内存缓存，TTL 取 `archive_config.cache_expire_time`（默认 24 小时） |
| 分集详情 | 按需查询单季（与 MoviePilot 的懒加载一致），不逐季预取 |
| 搬运方式 | `move`（默认）/ `copy` / `hardlink` / `symlink`；移动失败时回退复制 |
| 附属文件 | 同名字幕（`.srt .ass .ssa .sup .sub .idx`）与元数据（`.nfo .jpg .jpeg .png .webp`）随视频改名一起搬运 |
| NFO 落位 | 电影与视频同名同目录；剧集根目录 `tvshow.nfo`；季目录 `season.nfo`；单集与视频同名同目录 |
| 图片落位 | 通用名 `poster` / `backdrop` / `logo` / `banner` / `thumb` / `disc` / `clearart`；季目录用 `poster`；单集剧照用视频名做前缀 |
| 写入策略 | `missingOnly`（仅缺失）/ `overwrite`（覆盖）/ `skipExisting`（跳过）/ `upgrade`（质量升级），对齐 MoviePilot `ScrapingPolicy`；`upgrade` 下 NFO 内容有变化才覆盖，图片以更大分辨率（字节更大）视为更优 |
| 空目录清理 | 搬运完成后自底向上删除源目录下的空目录（`delete_dir`，默认开启） |
| 历史记录 | 记录刮削后的标题、年份、`tmdbid` / `imdbid` / `tvdbid` / `doubanid`、季集号与海报地址 |

新增接口（`/api/v1`）：

| 路径 | 方法 | 说明 |
|---|---|---|
| `/scrape/status` | GET | 刮削能力状态（可用数据源） |
| `/scrape/preview` | POST | 按标题/年份识别媒体信息，不落盘 |
| `/scrape/manual` | POST | 手动刮削指定文件或目录，写入 NFO 与图片 |
| `/scrape/config` | GET / POST | 读取 / 保存 `scraping_config` |

`scraping_config` 配置项：`enabled`、`source`、`metadata_mode`、`download_nfo`、
`download_image`、`write_tvshow_nfo`、`write_season_nfo`、`write_episode_nfo`、
`image_proxy`。任务级字段（`scrape`、`download_nfo`、`download_image`、
`metadata_mode`）优先于全局配置。`write_*_nfo` 分别控制剧集根目录、季目录与
单集 NFO 的落盘，关掉后对应文件与图片都不再写入。

## 仪表盘

| 项 | 值 | 来源 |
|---|---|---|
| 实时推送 | SSE 事件名 `system_status`，失败 5 秒后重连 | 前端 `index-CDbFIva0.js`：`Z6()` |
| 推送周期 | 2 秒（原版由后端推送，间隔未在明文里给出 → **estimated**） | 前端只做消费，无周期常量 |
| 同步/归档曲线区间 | `7d`（7 天）或 `30d`（30 天），默认 `30d` | 前端 `dashboard`：`Wo(M==="7d"?7:30)` |
| 容量单位进位 | 1024 进制，B/KB/MB/GB/TB，保留 1 位小数 | 前端 `yt()` |
| 网速单位进位 | 1024 进制，B/s…GB/s，保留 1 位小数 | 前端 `Z()` |
| 任务卡片 | `链接任务` = `active/total`，`归档任务` = `active/total` | 前端 `dashboard` 的 `t.value` |

## 文件浏览

| 项 | 值 | 来源 |
|---|---|---|
| 默认根目录 | `global_settings.default_dir`，默认 `/` | `GlobalSettings.default_dir` |
| 条目字段 | `name`、`path`、`type`（`dir`/`file`）、`size`、`extension`、`mtime` | 前端 `file_manager`：收藏项构造 `{name,path,type,size,extension,mtime}` |
| 目录排在文件前 | 是 | 前端列表排序（**estimated** 具体顺序） |

## 日志

| 项 | 值 | 来源 |
|---|---|---|
| 日志文件 | `symedia.log`、`autosymlink.log`、`archive.log`、`meta_weight.log`、`plugin.log`、`archive_watcher.log`、`clouddrive.log`、`telegram_subscribe.log` | 前端 `logs-C9VH-j7v.js` |
| 行格式 | `【级别】时间 - 内容` | 前端正则 `^【(.*?)】[0-9\-:]*\s(.*?)\s-\s(.*)$` |
| 前端保留条数 | 最近 300 行 | 前端 `p.value.slice(-300)` |
| 级别过滤 | `ALL` / `INFO` / `DEBUG` / `ERROR` / `WARNING` | 前端 `B` 常量 |

## 本版本未实现（原版有）

- Telegram / 微信通知、Telegram 频道订阅与搜索
- Emby / Plex 深度联动（只保留连接测试与媒体库列表）
- 封面制作的图片合成与生成（`/plugin/cover_maker/generate|preview|upload` 等仍是
  空实现；配置类的 `get_config|save_config|background_color|font_color|font_list`
  已可用）、秒传、字幕提取/转换、DockerCopilot、自更新
- 静态封面制作（`/plugin/static_cover_maker/*`）、插件页自带的其它 UI 资源
- 123 / 阿里 / 夸克 / 天翼 / 光鸭网盘助手（按需求只保留 115）
- 订阅日历的排期引擎（`/telegram_subscribe/calendar` 已按前端契约返回数据，
  但排期表 `telegram_subscribe_schedule` 的生成逻辑未实现，当前为空）

## 反编译证据（原始程序）

原版不是原生程序，而是 Python 3.12.7 + PyArmor 9.1.6 pro 的商业授权包：镜像内 515 个 `.py` 被加密，174 个明文 `.py`，16 个明文 `.pyc`（magic 3531），唯一的原生组件是 `app/core/pyarmor_runtime.so`（ELF x86-64、已 strip、796488 字节、sha256 `ead53c4b…f86b33a0c`）。Deep 模式（Ghidra 12.2，镜像基址 0x100000）打开该 `.so` 后，得到以下原生函数；Python 侧则用明文 `.pyc` 的反汇编（CPython 3.12 指令流）逐条恢复语义。两者的地址一并列在每行末尾。

### 原生加载器 `pyarmor_runtime.so`

| 函数 | 地址 | 恢复出的规则 |
|---|---|---|
| `processEntry entry` | 0x0a720 | 模块入口；先初始化运行时再交给 CPython |
| `PyInit_pyarmor_runtime` | 0x10490（4759 字节） | 读 `sys.version_info`；`dlopen`/`dlsym` 取 `PyCell_Get/New/Set`；`PyModule_Create2(..., 0x3f5)`（Python 3.12 ABI） |
| `__pyarmor__` | 0x0cd20 | 解密分派：`1`=UTF-8 文本、`2`=还原 code object、`3`=导入模块、`4`=执行 pyc；任一失败走 `PyErr_Format(..., "protection exception (%d)", 0x10002df)` |
| 错误格式串 | 0x0a5853 | `"%s (%d:%d)"`（文件名、行、列） |
| `.pyarmor.ikey` 头 | — | 魔数 `0x6f2d728b`，最大长度 `0x4000` |

加密模块在未授权时抛 `RuntimeError: unauthorized use of script (1:1125)`；`Symedia.__main__` 打印 `未设置许可证！` 后退出（许可证来自 `LICENSE_KEY` 环境变量或 `license` 配置）。因此在不对商业许可做绕过的前提下，这部分业务代码无法读取——这也决定了下面能给出的只有明文 `.pyc` 覆盖到的部分。

### 队列与任务（`module/task/queue_manager.pyc`、`task_manager.pyc`）

| 函数 | 代码对象地址:行 | 规则 |
|---|---|---|
| `QueueManager._read_max_size` | 0x7f0409381fb0:13 | 环境变量 `SYMEDIA_TASK_QUEUE_MAXSIZE`，默认 1024，最小 1 |
| `QueueManager.add_task` | 0x7f04092c7ee0:23 | `queue.put((task_id, task_config), timeout=5)` |
| `QueueManager.get_task_status` | 0x562ba50dc530:28 | 返回 `running` / `queued` / `unknown` |
| `QueueManager.take_task` | 0x7f040932bc30:37 | 取出并置为运行中（原子） |
| `QueueManager.finish_task` | 0x562ba50b5420:47 | 结果缺省 `{status:'finished',success:None,message:'处理器未报告业务结果'}`；结果表最多 100 条，超出 `popitem(last=False)` |
| `QueueManager.snapshot` | 0x7f04092c9930:60 | 返回 `(current_task_id, [task_ids])` |
| `TaskManager.__init__` | 0x562ba50e2dc0:15 | `TaskThreadHelper(max_workers=1)` |
| `TaskManager.add_task` | 0x562ba506cc90:240 | 名称 `name|title|Task_{id}`；去重、队列满、入队三种结果 |
| `TaskManager._format_time_ago` | 0x562ba50aa700:84 | ≥30 天→`N个月前`；≥7 天→`N周前`；≥1 天→`N天前`；≥1 小时→`N小时`（有零头再拼 `M分钟前`）；≥1 分钟→`N分钟前`；否则 `N秒前` |
| `TaskManager._normalize_result` | 0x562ba50e5620:169 | `None`→finished；`bool`→completed/failed；`dict` 看 `success`/`status`；`skipped` |

`TaskManager.add_task` 的三种消息逐字为：`任务 '{name}' 已在运行或等待中，本次提交已跳过`、`任务 '{name}' 队列已满，未入队`（状态 `rejected`）、`任务 '{name}' 已添加到队列`。

### 日志（`module/log/__init__.pyc`、`LogBase.pyc`）

| 函数 | 代码对象地址:行 | 规则 |
|---|---|---|
| `LogBase._log_message` | 0x562ba5006c80:24 | 任务运行中写 `{log_file}-{task_id}.log`，否则写 `{log_file}.log`（两者都再汇入 `symedia.log`） |
| `LoggerManager.__setup_logger` | 0x562ba506d7d0:122 | `RotatingFileHandler(mode='a', maxBytes=31457280, backupCount=1, encoding='utf-8')`；文件格式 `【%(levelname)s】%(asctime)s - %(message)s`；控制台格式 `%(leveltext)s%(asctime)s - %(message)s`；日期 `%Y-%m-%d %H:%M:%S,%f` 截到毫秒；级别 `DEBUG`（当 `settings.DEBUG`）否则 `INFO`；目录 `settings.LOG_PATH` = `config/logs` |
| `CustomFormatter.format` | 0x7f0409381fb0:41 | `leveltext = color(levelname + ':') + ' '*(9-len(levelname))`；颜色 DEBUG 青、INFO 绿、WARNING 黄、ERROR 红、CRITICAL 亮红 |

### 线程池默认值（`helper/thread.pyc`）

主线程 16、任务 8、同步 1、传输 1、刮削 1、元数据 2（待处理 8）、媒体通知 2、云盘监视 4、插件 8、Bot 4、Telegram-115 1（待处理 16）。Rust 版按“只保留 115”收敛为：同步与传输各 1 个 worker（`SYMEDIA_SYNC_THREAD_MAX_WORKERS` 默认 1），队列上限 1024（`SYMEDIA_TASK_QUEUE_MAXSIZE`）。

### STRM（`utils/strm.pyc`）

| 函数 | 代码对象地址:行 |
|---|---|
| `url_unquote` | 0x7f0409381fb0:9 |
| `StrmUtils.__init__` | 0x7f0409298b70:32 |
| `StrmUtils.test_create_strm` | 0x7f0409298a30:58 |
| `StrmUtils.create_strm` | 0x562ba50fce10:64 |
| `StrmUtils.create_strm_link` | 0x7f04093ddce0:102 |
| `StrmUtils.check_strm` | 0x562ba5082000:112 |
| `StrmUtils.replace_strm_link` | 0x7f04092f8960:132 |

`create_strm` 的写法与 Rust 版一致：`.strm` 内容为 `cloud_url + 后缀 + 相对路径`；`cd2` 模式下整段按 `urllib.parse.quote(safe="")` 百分号转义，其余模式只转义路径中的特殊字符。

## 与线上原版对照（对一台原版测试部署取样，域名已隐去）

对线上部署的原版逐个接口取样（带管理员令牌），并同时请求 Rust 版对比状态码与响应键：

| 接口 | 原版事件名 | 推送间隔 | 载荷 |
|---|---|---|---|
| `/api/v1/system/status` | `system_status` | 2 秒 | `system_usage{cpu_usage,memory_used,memory_total,network{upload_speed,download_speed}}`、`task_status{link{active,total},archive{active,total}}`、`disk_usage{used,total,free,percent}`、`recent_tasks{sync_task,archive_task}`（各含 name/date/task_id/status/success/message） |

「系统占用」是**本程序自己**的占用，不是整机：测试部署实测 `memory_used=376.5`，正是容器内 `python3` 进程的 RSS（`ps` 385536 KB ÷ 1024 = 376.5 MB），`memory_total=1966.9` 是整机 `MemTotal`（2014140 kB）；`cpu_usage=8.5` 是 `psutil.Process().cpu_percent()` 的单核口径。Rust 版按同一口径：`/proc/self/statm` 的 RSS、`/proc/self/stat` 的 utime+stime 差分（除以实际间隔，单核 100% 记满），`memory_total` 取 `/proc/meminfo` 的 `MemTotal`；网络速率仍是整机 `/proc/net/dev`（原版同样用 `psutil.net_io_counters()`）。
| `/api/v1/autosymlink/task_status` | `task-status` | 1 秒 | `{running, waiting, total}` |
| `/api/v1/transfer/task_status` | `task-status` | 1 秒 | 同上 |
| `/api/v1/transfer/transfer_history` | `transfer-history` | 3 秒 | 最新归档历史数组 |
| `/api/v1/system/logging` | 无事件名 | 有新日志时 | `data: 【INFO】时间 - 内容` |

- 登录背景图：`GET /api/v1/login/wallpapers`（免认证，前端每 10 秒轮询）每次随机返回一张 `https://image.tmdb.org/t/p/original/<backdrop_path>` 剧照；Rust 版用 TMDB 的 `/trending/all/week`、`/movie/popular`、`/tv/popular` 聚合成池子缓存 1 小时，每次从池中随机取，TMDB 不可用时退回内置渐变图。
- 认证：除 `/api/v1/login/access-token` 与 `/api/v1/login/wallpapers` 外，所有接口都要 `Authorization: Bearer`；EventSource 用 `POST /api/v1/auth/sse-ticket` 拿 120 秒一次性票据再以 `?ticket=` 访问。未认证返回 `401 {"detail":"未认证或凭证无效"}`，未实现路径返回 `404 {"detail":...}`。
- 登录：前端用 `FormData` 提交 multipart，原版同时接受 urlencoded 与 multipart（Rust 版三者都支持）。
- 归档历史记录字段：`id, src, dest, dest_dir, mode, rule_id, type, category, title, year, tmdbid, imdbid, tvdbid, doubanid, season, episode, season_episode, image, status(布尔), errmsg, date, files(JSON 字符串), file_size, extra_info`；失败的记录同样入库（`status:false` + `errmsg`）。
- `cloud_type` 默认 `cd2`，即 `.strm` 里整段路径按 `urllib.parse.quote(safe="")` 百分号转义（中文与 `/` 都编码）。
- 同步任务、归档任务、媒体规则、115 设置、云盘状态等列表项的字段集合与原版逐项一致（用该部署返回的键集对比，两版无差异）。

## 线上数据库结构（symedia.db）

从线上实例 `/app/config/symedia.db`（121 MB，SQLite）导出建表语句逐项核对，Rust 版的持久化字段与之对齐：

- 表：`config(name, config JSON, created_at, updated_at)`、`transferhistory`、`synchistory(id, symlink_count, strm_count, date)`、`moviecache(tmdbid, timestamp, data)`、`tvcache(tmdbid, timestamp, data, season_data, episode_groups_data)`、`tmdbinfo(tmdbid, type, title, year, poster, overview, season_years, updated_at)`、`meta_weight(id, config)`、`filerenamer_presets(id, name, settings)`、`static_cover_tasks|claims|previews|assets`、`telegram_subscribe(id, task_info)`、`twofa` / `twofa_pending`、`douban_media_map`、`discover_playback_progress(tmdbid, media_type, payload, updated_at)`。
- `transferhistory` 列顺序：`id, src, dest, dest_dir, mode, rule_id, type, category, title, year, tmdbid, imdbid, tvdbid, doubanid, season, episode, season_episode, image, status, errmsg, date, files, file_size, extra_info`，索引建在 `date`、`id`、`src`、`title`、`tmdbid` 上——与 `src/stats.rs` 的 `TransferHistoryEntry` 字段一一对应。
- 任务本身不存在独立表，都以 `config` 表的 `name` 行保存（`sync_list`、`transfer_list`、`media_rule_config`、`settings_115`…），所以 Rust 版的配置文档按同一组顶层键组织。
- 配置顶层共 60 余个键；Rust 版 `default_config()` 现已补齐线上存在的全部键（`cloud_mount_watcher`、`cloud_drive_transfer_refresh_dir`、`telegram_subscribe_config`、`hdhive_config`、`hdhive_subscribe`、`emby_delete`、`emby_ranking`、`docker_copilot_helper`、`self_update`、`media_search_history`、`discover_file_tags`、`discover_playback_state`、`telegram_search_history`、`cover_maker`（5 套模板）、`custom_background_color`、`custom_font_color`、`cover_maker_scheduled`、`music_sync.netease`、`prefessor`/`pain`/`pain_archive`，以及 `notify_config` 的 Telegram/微信全部通知开关），值取中性默认，真实凭据不复制。

## CloudDrive2 集成（gRPC）

原版的 115 网盘通过 CloudDrive2 挂载为本地目录。Rust 版直接用官方 gRPC 接口（`proto/clouddrive.proto` v1.2.0，方法名与消息字段取自 https://www.clouddrive2.com/api/CloudDrive2_gRPC_API_Guide.html），实现了：

- `GetSystemInfo` / `GetToken`（用户名密码换 JWT，之后所有请求带 `authorization: Bearer`）/ `GetMountPoints`。
- 连接参数：`cloud_drive_config.host`（默认 `localhost`）、`.port`（默认 `19798`）、`.username`、`.password`、`.api_token`。
- “一键获取根目录”（`POST /autosymlink/get_cloud_root_path`，body `{"path": "..."}`）：在 `GetMountPoints` 返回的挂载点里找媒体路径的最长前缀作为 `cloud_root_path`，最后一段作为 `cloud_name`；不在任何挂载点下时返回 `{"success":false,"message":"获取失败：...","data":null}`（与原版错误信封一致）。
- 另提供 `GetSubFiles`（目录浏览）、`GetSearchResults`（搜索）、`GetDownloadUrlPath`（115 直链）三个封装，供文件管理与后续插件使用。

## 插件与工具实现

以下接口已从“未实现”改为真实实现（凭据从设置读取，未配置时返回明确错误）：

| 接口                                                 | 行为                                                    |
| -------------------------------------------------- | ----------------------------------------------------- |
| `POST /plugin/text_editor/edit`                    | 有 `content` 时写文件，否则读取；自动建父目录                          |
| `POST /plugin/easy_file_delete`                    | 在 `folder_path` 下删除 `paths` 指定的文件/目录（防目录穿越）           |
| `POST /plugin/subtitle_converter/convert`          | SRT↔ASS↔TXT 互转，编码经系统 iconv（GBK/GB18030/BIG5/UTF-16 等） |
| `POST /plugin/subtitle_extractor/preview`          | 用 `ffprobe` 列出每个视频的字幕轨                                |
| `POST /plugin/subtitle_extractor/extract`          | 用 `ffmpeg -map 0:s:N` 提取字幕                            |
| `POST /plugin/filerenamer/scan_files`              | 扫描目录视频并用媒体识别给出标题/年份/季集                                |
| `POST /plugin/filerenamer/preview`                 | 按规则（普通/正则替换）预览新文件名                                    |
| `POST /plugin/filerenamer/rename`                  | 按 `items` 或规则执行重命名                                    |
| `POST /plugin/fast_delete_115_files`               | 用 driver115 批量删除（进回收站）                                |
| `GET /plugin/docker_copilot_helper/containers`     | 读取 `docker ps` 容器列表                                   |
| `POST /plugin/docker_copilot_helper/manual_update` | 按容器名 `docker restart`                                 |
| `POST /system/telegram_test`                       | Telegram Bot `sendMessage`（未配置时提示）                    |
| `POST /system/lets_update`                         | 查询 GitHub 最新 release 并比较版本                            |
| `POST /plugin/emby/emby_library_names`             | 读取 Emby 虚拟媒体库                                         |
| `POST /plugin/emby/change_emby_library_cover`      | 上传媒体库封面                                               |

## 第三方服务集成

除 115 以外的网盘驱动（123/阿里/夸克/光鸭/189）按需求不实现；其余原先“未实现”的接口均已接入真实调用：

- **TMDB**（`global_settings.tmdb_api_key` + `tmdb_domain`）：`/media/detail`、`/media/season_episodes`、`/media/similar`、`/media/recommendations`、`/media/credits`、`/media/name_recognize`、`/media/tv_season_status`、`/tmdbinfo/detail`、`/discover/tmdb_movies`、`/discover/tmdb_tvs`；未配置 Key 时返回明确错误。
- **豆瓣**：`/discover/douban_movies|douban_tvs|douban_rankings` 直接读取豆瓣公开 JSON 接口（已实测返回真实榜单）。
- **Telegram**：`/telegramsearch/search` 抓取 `t.me/s/<频道>?q=` 公开预览页并解析消息；频道、搜索历史、订阅任务保存在配置中（增删改查齐全）。
- **微信**：`/plugin/custom_notify/*` 支持企业微信机器人与 Server 酱 webhook。
- **Emby 深度**：`emby_merge_version`、`emby_missing_checker`、`emby_chasing`、`emby_delete_replacement` 走 Emby REST（`/Items`、`/Library/Refresh`、`/Items/{id}`）。
- **字幕**：`subtitle_extractor/add_file|clear|extract|preview`、`subtitle_converter/extract_file|font_list`（`fc-list` 字体、`ffmpeg` 提取）。
- **封面制作**：`cover_maker/generate|preview` 用 `ffmpeg drawtext` 合成，`random_select` 随机选图。
- **Hdhive**：`status`、`checkin/run` 用配置里的 Token 调 API。
- **网易云**：保存账号配置；同步需要登录态，返回明确提示。
- **115 秒传**：`secupload_115/restart_task/{id}` 计算 SHA-1 后 `upload_init`，命中秒传直接完成，否则 `upload_file` 上传。
- **元数据下载**：`fast_download_metadata` 下载图片到指定路径。
- **媒体库**：`/discover/media`、`/discover/library_items`、`/browse/media/search`、`/discover/search_resources` 基于归档任务的目标目录做本地检索；`/discover/playback/resolve` 经 CloudDrive2 取 115 直链。

## 运行时验证（Rust 版）

- 登录：`admin` / `admin` 换取 JWT，错误密码返回 401 与 `detail`。
- 仪表盘 SSE：`system_status` 每 2 秒推送 `cpu_usage`、`memory_*`、`disk_usage`、网络速率与任务数。
- 链接同步（本地目录）：`.mkv` 生成 `.strm`（`cloud` 模式为 `cloud_url + 后缀 + 路径`；`cd2` 时整段百分号转义，与 `urllib.parse.quote(safe="")` 一致），`symlink_ext` 生成软链接，`metadata_ext` 复制 `poster.jpg`；日志写入 `autosymlink.log`。
- 归档：`阿甘正传.Forrest.Gump.1994.1080p.BluRay.x264-CMCT.mkv` → `阿甘正传 Forrest Gump (1994)/…- 1080P.BluRay.H.264-CMCT.mkv`（标题止于年份，空占位符不留下 `..`、`.-`、`{tmdb-}`）。
- 媒体识别：`某剧.S01E05.2023…` → 剧集 S01E05 / 2023；`1917.2019…` → 电影《1917》/ 2019；`庆余年.第二季.第12集…` → S01E12。
- 截图：`--screenshot` 输出 2864×1800 PNG，登录页与仪表盘正常渲染。

### 归档/刮削重写后的运行时验证

- 解析器修复：原 `metaparse` 的词元循环在遇到年份、分辨率、片源或编码词元时
  不会推进游标，导致 `parse()` 死循环（所有 `metaparse` 用例都无法完成）。
  现已在每个消费词元的分支推进游标。
- 发布组提取：改为在去掉扩展名的文件名上匹配，并排除资源词与片源后缀，
  `…-CMCT.mkv` → `CMCT`，`…WEB-DL.H.264.AAC.mkv` → 无发布组。
- 命名模板：`{tmdb-{{tmdbid}}}` 条件分组先于 Jinja 子集求值，刮削到
  `tmdbid` 后目录名形如 `黑客帝国 (1999) {tmdb-603}`——花括号是 MoviePilot
  回查 TMDB ID 的 legacy 标记（`app/domain/metainfo.py` 的 `\{tmdb[=\-](\d+)\}`），
  必须保留，与前端预览 `transfer_list` 的 `Dt()` 口径一致；变量为空时整组
  删除，不留 `{tmdb-}` 残渣。文件名清理也不再吃掉扩展名前的分隔符，
  不会出现 `.mkv.mkv`。
- 归档任务（真实 TMDB）：`庆余年.S01E05.2023.1080p.WEB-DL.H.264.AAC.mkv` →
  `庆余年 (2019) {tmdb-95842}/Season S01/`，生成 `tvshow.nfo`、`season.nfo`、
  单集 NFO 与剧照，字幕随行；`黑客帝国.1999.2160p.BluRay.x265.10bit.DTS-HD.MA.5.1-CMCT.mkv`
  → `黑客帝国 (1999) {tmdb-603}/`，生成海报、背景图、Logo 与 NFO，
  文件名 `黑客帝国 (1999) - 2160p.BluRay.X265 10bit 5.1-CMCT.mkv`。
- 无 TMDB ID 时目录名不残留占位符：`未知影片名.2020.1080p.WEB-DL.H.264-XYZ.mkv`
  → `未知影片名 (2020)/`。
- 手动刮削：`/api/v1/scrape/manual` 对单个文件写入同名 NFO，并下载
  `poster.jpg` / `backdrop.jpg` / `logo.png`。
- 元数据策略：`/api/v1/scrape/config` 把 `write_tvshow_nfo` 置为 `false` 后
  重跑归档，剧集根目录不再生成 `tvshow.nfo`，季目录与单集 NFO 仍正常落盘。
- 历史入库：`/api/v1/history/transfer` 记录刮削后的标题、年份、`tmdbid`、
  `imdbid`、`tvdbid`、`season_episode` 与海报地址。

### 前端点击走查后的运行时验证

用 Chrome DevTools Protocol 真机点击前端（18 个导航页全部走一遍），把
「前端调用 → 后端路由 → 实际行为」对齐了一遍，抓出并修掉的问题：

- 永久缓存页（`/tmdbinfo_persist`）此前必然报「获取数据失败」：前端要
  `/api/v1/tmdbinfo/list|search|info|save|delete|batch_delete|clear`，后端
  只有 `save`。现在整组接口齐备，页面可正常增删查。
- 前端把 `tmdbid` 当字符串提交，`/tmdbinfo/save` 之前按数字解析会被拒；
  现由 `value_as_i64()` 兼容两种类型。
- 剧集永久缓存命中不了：文件名里的年份（2023）和剧集首播年（2019）不同，
  原实现要求年份完全相等。现改为「年份软匹配 + 取最近年份」。
- `/meta_weight/save_rule` 之前 404（权重洗版页空白），`/meta_weight/rules/{id}`
  的 GET/PUT/DELETE 也缺；现已补齐 `GET /rules`、`GET /rules/{id}`、
  `PUT /rules`、`POST /save_rule`、`DELETE /rules/{id}`。
- `/media/search`（手动归档弹窗的媒体搜索）缺失，现按
  `{type, metadata_source, tmdbid, douban_id, poster_path, title, year, overview}`
  返回候选。
- `/transfer/manual`（归档弹窗「添加归档任务」）缺失：现在接收
  `{items, history_ids, transfer_task_id, transferForm}`，取所选条目的公共父
  目录作为 `source_dir`，并把 `items` 作为显式文件清单传给归档器。
- `/tmdbinfo/tmdb_tv_season_episode_count` 缺失：返回
  `{"0":25,"1":46,"2":36,"3":1}` 这样的季集数表。
- 文件管理页的「识别重命名」「重命名目录下所有文件」调用的
  `/media/auto_rename_dir|auto_rename_file|auto_rename_files` 全部缺失：
  现在按归档规则的命名模板 + TMDB 刮削结果给出建议名，
  `auto_rename_files` 会真正落盘改名。
- 发现页「演员搜索」调用的 `/media/person_search` 缺失：现在返回
  `{person: {id, name, profile_path, …}, items: [参演作品…]}`。
- 插件「动态封面」的 `/plugin/cover_maker/get_config|background_color|font_color|font_list`
  缺失：现在读配置里的 `cover_maker` / `custom_background_color` /
  `custom_font_color`，字体列表扫描 `/usr/share/fonts` 分类为中英文。
- 插件「CloudDrive2 助手」的 `/plugin/cloud_drive_helper/refresh_token` 与
  `reset_and_add_mount_point` 缺失：前者用用户名密码换新令牌并写回配置，
  后者调 CD2 的 `RemoveMountPoint` + `AddMountPoint`。
- 订阅日历页调用的 `/telegram_subscribe/calendar` 之前 404（整页报错），
  现在按前端契约返回 `{month, today, items}`，排期数据取自
  `telegram_subscribe_schedule`。

### 归档监控（实时监控 / 定时扫描）

前端归档任务有两个监控开关，此前后端只存配置、不跑任何监听：

| 开关 | 配置字段 | 行为 |
|---|---|---|
| 实时监控 | `switch` | 轮询间隔固定 30 秒 |
| 定时扫描 | `schedule_switch` | 轮询间隔取 `scan_interval`（最小 30 秒） |

`src/monitor.rs` 是新增的后台循环（每 10 秒一个节拍）：扫 `source_dir`
下的视频文件，按 `ignore_keywords` / `ignore_suffix` / `min_filesize` 过滤，
用「路径 + 大小 + 修改时间」判重，只把新文件交给 `ArchiveManager::start`，
已处理过的文件不会重复归档。

走查实测：监控目录 `/tmp/cdp/inbox` 里的
`黑客帝国.1999.2160p.BluRay.x265.10bit.DTS-HD.MA.5.1-CMCT.mkv` 被自动归档成
`黑客帝国 (1999) {tmdb-603}/`，含 NFO、海报、背景图与 Logo，源文件移走。

### 前端预设与后端默认值的口径

前端「归档刮削 → 规则列表 → 新建规则」里的推荐预设，就是后端兜底默认：

- 电影文件夹：`{{title}} ({{year}}) {tmdb-{{tmdbid}}}` → 预览
  `流浪地球 (2019) {tmdb-535167}`
- 电影文件：`{{title}} ({{year}}) - {{videoFormat}}.{{edition}}.{{videoCodec}}.{{audioCodec}}-{{releaseGroup}}{{fileExt}}`
- 剧集文件夹：`{{title}} ({{year}}) {tmdb-{{tmdbid}}}/Season {{season}}`
- 剧集文件：`{{title}}.{{year}}.{{season_episode}}.第{{episode}}集.{{videoFormat}}.{{edition}}.{{videoCodec}}-{{releaseGroup}}{{fileExt}}`

`{tmdb-}` 分组求值时**保留花括号**（这是 MoviePilot 回查 TMDB ID 的 legacy
标记），只有变量为空时才整组删除。

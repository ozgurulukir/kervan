# Kervan Windows Service

Kervan 可以作为 Windows Service（或交互桌面上的每用户计划任务）运行，实现开机自启、后台常驻、统一管理。`install.ps1` 是 Windows onboarding 的主入口：注册服务/计划任务的同时固定一个**共享的会合目录**（`KERVAN_SOCKET_DIR`），保证服务（可能以 LocalSystem 运行）与用户会话中的 CLI/网关解析到**同一个命名管道与发现元数据**。交互桌面默认（`-Mode Auto`）注册**无需管理员权限**的每用户 `ScheduledTask`（#940）；`MachineService` 仅用于无头/开机常驻场景。

## 前置条件

- Windows 10 / 11 或 Windows Server 2016+
- PowerShell 5.1+（管理员权限仅在 `-Mode MachineService` 或卸载已注册服务时需要；默认 `ScheduledTask` 无需提升）
- `kervan-core.exe`：仓库构建产物 **或** release asset 解压产物（见下）
- Node.js 22.19+（仅客户端 CLI/网关需要；见根 `package.json` 的 `engines`）

## 获取 daemon 可执行文件

安装脚本按以下顺序解析 `kervan-core.exe`：

1. `-DaemonPath <path>` — 显式指定（构建产物或解压的 release asset）
2. 仓库构建输出：`kervan-core\target\release\kervan-core.exe`
3. `PATH` 上的 `kervan-core.exe`

三者皆无时，脚本会打印 release 指引（下载 asset → 解压 → 用 `-DaemonPath` 重跑）。Release asset 的自动下载是已记录的 follow-up；首个 Windows release 发布前，asset 文件名以 releases 页面为准。

开发构建：

```powershell
cd kervan-core
cargo build --release
```

> 已安装的 `KervanDaemon` 若正从构建输出运行（`DaemonPath` 解析顺序第 2 项，源码构建安装的默认路径），运行中的服务会以内核镜像锁持有 `kervan-core.exe`，`cargo build --release` 的链接步骤会先于安装器失败：`error: failed to remove file ...\kervan-core.exe` / `Access is denied. (os error 5)`。升级前先 `Stop-Service KervanDaemon`，构建完成后再重跑 `install.ps1 -NonInteractive`（它会重启服务）；安装器自身的复制步骤在解压 asset 升级路径（服务从非构建位置运行）下仍保持锁感知，见[升级](#升级)一节。

## 一键安装（推荐）

普通（非提升）PowerShell 即可 —— 交互桌面默认注册每用户 `ScheduledTask`，无需管理员权限：

```powershell
cd C:\path\to\Kervan
PowerShell -ExecutionPolicy Bypass -File deploy\windows\install.ps1
```

只有显式选择无头 Windows 服务（`-Mode MachineService`）或卸载已注册服务时才需要**管理员身份**：

```powershell
cd C:\path\to\Kervan
PowerShell -ExecutionPolicy Bypass -File deploy\windows\install.ps1 -Mode MachineService
```

### 参数

| 参数                                        | 说明                                                                                                |
| ------------------------------------------- | --------------------------------------------------------------------------------------------------- |
| `-DaemonPath <path>`                        | 直接指定 `kervan-core.exe`（构建或 release asset 解压均可）                                         |
| `-Mode Auto\|ScheduledTask\|MachineService` | 托管模式：默认 `Auto`（交互桌面为每用户 `ScheduledTask`；非交互/显式 `-RunAs` 为 `MachineService`） |
| `-RunAs LocalSystem\|CurrentUser`           | 仅 `-Mode MachineService` 有效，默认 `LocalSystem`（见"服务账户与凭据范围"一节）                    |
| `-NonInteractive`                           | 全自动：不再 `Read-Host` 询问；已存在的服务/任务直接替换；需要密码的模式会明确报错                  |
| `-Uninstall`                                | 单脚本双模式：转调 `uninstall.ps1`（`-Purge` 一并透传）                                             |
| `-Purge`                                    | 仅配合 `-Uninstall`：连数据目录一起删除                                                             |

> **交互桌面默认模式（#940）**：`ScheduledTask` 注册以当前操作员身份运行的登录计划任务（`At log on`, `Interactive` 令牌）：**无需管理员权限或密码**，与 CLI 共享 `%USERPROFILE%\.kervan`（跳过下文 `MachineService` 第 3–5 步服务注册与 ProgramData 加固），且工具 shell 原生可用 Windows Credential Manager（如 `gh auth`）。`MachineService`（`LocalSystem`）适合无头/开机常驻服务端。已注册 `KervanDaemon` 服务时，`-Mode Auto` 保持 `MachineService`（自提权重跑升级同样如此，#943）；要改为每用户计划任务，先用管理员权限运行 `uninstall.ps1` 移除服务。

### 脚本会自动

1. 按上述顺序定位 `kervan-core.exe`
2. 创建共享会合目录并设置 `KERVAN_SOCKET_DIR`（作用域变量在服务注册**成功后**才落盘 —— 安装中止/失败不会留下指向空目录的残留变量）：
   - `LocalSystem` 模式：`C:\ProgramData\kervan\sockets`，写入 **Machine** 作用域环境变量
   - `CurrentUser` 模式：`<你的 TEMP>\kervan-sockets`，写入 **User** 作用域环境变量
   - `LocalSystem` 模式下，`C:\ProgramData\kervan` 根目录在创建任何子目录**之前**先加固：属主为 `Administrators`，受保护的 DACL 授予 SYSTEM + Administrators 完全控制、`Users` 只读（`(OI)(CI)RX`，发现元数据 `kervan.json` 要能被用户会话扫描——#831 威胁的是**写入**，不是读）并关闭继承；若该路径已存在但是 reparse point（junction/符号链接）或**外来属主**的未加固目录，安装会**失败关闭**并给出修复指引（#831）。已存在的子目录里若藏着 junction，同样失败关闭并点名该子目录。`verify-install.ps1` 的 `HARDENING` 步骤会断言这一点。
   - **升级路径**：属主为 SYSTEM/Administrators 的已存在根目录（即 #831 之前由本安装器创建的目录——标准用户无法创建属主为这些组的 ProgramData 子目录）会被**原位加固**并复检，不再要求删除整个目录（删除会连带服务配置 `config.json`、会话与技能）。只有外来属主或 reparse point 仍然拒绝。
3. 通过二进制自带的 `--install-service` 注册服务（binPath 对空格路径正确加引号，`start=auto`，含描述）
4. 配置崩溃自动恢复：`sc.exe failure ... actions= restart/5000/...`（前三次失败 5 秒后重启，稳定一天后计数清零）
5. 写入**服务级 Environment**（`HKLM\...\Services\KervanDaemon\Environment`，SCM 每次启动服务时都会合并）：`KERVAN_SOCKET_DIR`（LocalSystem 模式还包含 `HOME=C:\ProgramData\kervan\home` 与 `KERVAN_HOME=C:\ProgramData\kervan\home\.kervan` —— 两族解析器都落在同一数据根，见下）
6. 启动服务并轮询发现元数据（`kervan.json`）确认就绪
7. 打印安装摘要（服务状态、管道名、配置位置、后续步骤）

### 为什么需要 KERVAN_SOCKET_DIR

LocalSystem 的 `%TEMP%` 是 `C:\Windows\Temp`，`~` 是 systemprofile —— 服务把发现元数据写到 `C:\Windows\Temp\kervan-sockets\`，而用户 CLI 在自己的 `%TEMP%\kervan-sockets\` 里扫描，永远找不到。固定 `KERVAN_SOCKET_DIR` 后，`kervan-core`（`paths::socket_dir`）与 `ts-ipc`（`getSocketDir`）在所有平台优先读取该变量，服务与客户端必然在同一个目录/管道上会合。未设置该变量时，Unix 行为与历史完全一致（Linux 固定 socket 仍 rooted 于 `$XDG_RUNTIME_DIR`）。

同理，服务的配置/trust/记忆主目录通过服务级 `HOME` **和** `KERVAN_HOME` 固定：`brand::home_opt()` **原样返回**（trim 后）`KERVAN_HOME`，而记忆、cron、evolution、session 等所有状态路径都走同一个解析器（不再有直接读 `$HOME` 的子系统），因此 `KERVAN_HOME` 一个变量即可把整个状态根钉在 `C:\ProgramData\kervan\home\.kervan`；`HOME` 仍被钉在父目录，作为解析器在 `KERVAN_HOME` 缺失时的回退，而不是 systemprofile 或 `C:\tmp`。

## 验证服务运行

```powershell
# 服务状态
Get-Service KervanDaemon

# 会合目录里有发现元数据（路径即 KERVAN_SOCKET_DIR）
Get-Content "C:\ProgramData\kervan\sockets\kervan.json"   # LocalSystem 模式
```

然后**开一个新终端**（环境变量只对新 shell 生效；新装 LocalSystem 服务会把安装用户 SID 钉进管道 DACL，普通终端即可直连 —— #906；未钉 SID 的旧安装需管理员终端），做一次 round-trip：

```powershell
# 若已构建 ts-ipc
node C:\path\to\Kervan\ts-ipc\dist\kervan.mjs health

# 否则
npx tsx C:\path\to\Kervan\ts-ipc\cli.ts health
```

`health` 成功即证明 CLI 连上了服务的命名管道 `\\.\pipe\kervan-kervan.sock`（管道名只由 socket 文件名派生，跨用户上下文有效）。**注意 #906**：管道以 daemon token 的默认 DACL 创建（SYSTEM + Administrators），标准（非提升）会话里的客户端会得到 `connect EPERM` —— 提升终端可用；需要普通会话直连时用 `-RunAs CurrentUser`。**新装LocalSystem服务会额外把安装用户的 SID 钉进管道 DACL**（服务级环境变量 `KERVAN_PIPE_CLIENT_SID`，daemon bind 时生成对应 ACE）：操作员的普通终端因此能直连，其余本地账户仍被内核拒绝；未钉 SID 的既有安装与被覆盖的手工环境变量遵循上一句的规则（提升终端 / CurrentUser）。**会合目录**这一层则由上面的 `kervan.json` 验证：meta 扫描型发现（交互式 TUI、各网关）依赖 `KERVAN_SOCKET_DIR` 指向同一目录 —— 没有它，这些客户端扫的是自己的 `%TEMP%\kervan-sockets\`，永远看不到服务的元数据。发现的存活探测（`process.kill(pid, 0)`）将 `EPERM` 视为存活；格式良好的探测只可能回答 `ESRCH`（已不存在）或 `EPERM`（存活但无权发信号），其余失败（含 Node 拒绝探测的畸形 pid）一律视为死亡（#915）：非提升客户端因此能认出 SYSTEM 服务的 meta，而不是把它当死进程丢弃、再 spawn 一个注定失败的引擎（其管道 bind 会立即以 "Access is denied" 失败）。

## 服务账户与凭据范围

|                                | `-Mode ScheduledTask`（交互桌面默认，#940）          | `-Mode MachineService -RunAs LocalSystem`                                                                        | `-Mode MachineService -RunAs CurrentUser`                              |
| ------------------------------ | ---------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------- |
| 管理员/密码                    | 不需要                                               | 需要管理员权限（无需密码）                                                                                       | 需要管理员权限 + 账户真实密码（Windows Hello PIN 会报 1069/7038/7000） |
| 状态根 & 工作区                | `%USERPROFILE%\.kervan`（与 CLI 共享，操作员可读写） | `C:\ProgramData\kervan\home\.kervan`（配置/秘密仅 SYSTEM+Admins；`workspace\` 对安装操作员开放 `RX`）            | `%USERPROFILE%\.kervan`（与 CLI 共享）                                 |
| Credential Manager / `gh auth` | **可用**（真实交互令牌）                             | **不可用**（tool shell 以 `NT AUTHORITY\SYSTEM` 运行；`GITHUB_TOKEN`/`GH_TOKEN` 亦被 `SENSITIVE_ENV_KEYS` 剥离） | 脆弱（服务令牌不一定加载完整用户凭据库）                               |
| 适用场景                       | 个人开发机 / 需要 `gh auth` 等用户凭据               | 无头服务器 / 无人值守开机常驻                                                                                    | 需要以特定账户开机常驻                                                 |

> **状态根与目录权限说明（#939）**：`LocalSystem` 模式下，`C:\ProgramData\kervan\home` 与 `.kervan` 使用独立 ACL（禁止 `Users` 继承读取明文密钥），安装与升级时会自动通过 `Repair-OperatorWorkspaceAcl` 为安装操作员的 SID 授予 `home` / `.kervan` 遍历权限以及 `home\.kervan\workspace` 的继承只读（`(OI)(CI)RX`），并在安装摘要输出 `Home workspace: ... (operator-readable: yes/no)`。
> 若复制 `config.json` 进服务目录后需要手工收紧密钥 ACL，请**仅收紧 `config.json` 文件本身**——切勿对整个 `.kervan` 目录执行 `/inheritance:r` 而把 `workspace` 一并锁死：
>
> ```powershell
> icacls 'C:\ProgramData\kervan\home\.kervan\config.json' /inheritance:r /grant:r 'SYSTEM:F' 'Administrators:F'
> ```
>
> 服务侧配置是快照：更换 provider 或轮换密钥后需重新复制并 `Restart-Service KervanDaemon`（守护进程只在启动时读取）。
> **无特权往返校验（#830）**：`deploy\windows\verify-install.ps1` 的 `ROUNDTRIP` 步骤现通过 `runas /trustlevel:0x20000` 主动降权至 Medium Mandatory Level（`S-1-16-8192`）执行 `kervan health`，真实验证标准用户会话经 `KERVAN_PIPE_CLIENT_SID` 访问 `LocalSystem` 命名管道。

## 升级

重新运行 `install.ps1` 即可（这就是升级路径）：已存在的服务会被替换（`-NonInteractive` 下自动，交互模式下确认），然后重新注册并启动。若 exe 路径不变（原地重编/重新解压），新二进制仍要先复制到服务路径——若 daemon 正从构建输出运行（见上文「获取 daemon 可执行文件」一节的注意事项），原地重编时锁更早就生效：`cargo build --release` 的链接步骤同样会被挡住——运行中的服务锁着该文件，所以照样走下一节的锁处理（脚本自动停止/恢复，或手动停止后复制），再 `Restart-Service KervanDaemon` 加载。

**运行中的服务会锁住二进制**：服务以内核镜像锁持有 `kervan-core.exe`（binPath 通常正是 `%USERPROFILE%\.kervan\bin\kervan-core.exe`）。仓库根目录的 `install.ps1` 在复制前会探测锁——管理员 shell 下先 `Stop-Service KervanDaemon` 再复制并在结束时恢复运行；非管理员交互 shell 会得到一次自提权重跑确认（`[Y/n]`，一次 UAC 提示；提升后的运行停下服务复制、结束后重启并做 `health` 往返验证），`-NonInteractive` 则在此停下、提示先手动停止，而不是复制中途报错退出（`-InstallService` 的最后一步本来就会启动服务）。直接调用本脚本（`deploy\windows\install.ps1 -DaemonPath <exe>`）升级时，请自行先停止服务，或让 `-DaemonPath` 指向未被锁定的新文件。

#831 之前安装的机器重跑 `install.ps1` 时，已有的 `C:\ProgramData\kervan` 根（属主 SYSTEM/Administrators、继承式 DACL）会被**原位加固**，数据（config、会话、技能）不受影响；只有 reparse point、外来属主或已存在子目录里的 junction 会失败关闭并给出定向修复指引（无需删除整个目录）。

## 管理命令

```powershell
Start-Service KervanDaemon
Stop-Service KervanDaemon
Restart-Service KervanDaemon
Get-Service KervanDaemon
sc qc KervanDaemon    # 查看详细配置（含失败恢复策略）
```

也可以通过 `services.msc`（在开始菜单搜索 "services"）图形化管理。

## 崩溃后 `daemon.lock` 的自动回收

Windows 没有 `flock`，daemon 改用 `LockFileEx` 在 `daemon.lock` 的一个越界字节上持有独占锁；锁由内核在进程退出（包括崩溃、`Stop-Process -Force`、服务被杀）时自动释放。文件里的 pid 只是给人看的提示，因此残留的 `daemon.lock` 不会阻止下一次启动，也不需要人工删除。第二个 daemon 仍会被内核锁拒绝。

若启动仍提示锁被占用，先确认是否真的还有 daemon 在运行：

```powershell
Get-Process kervan-core -ErrorAction SilentlyContinue
```

有进程时请先停止它；没有进程却仍被拒绝属于异常，请保留 `daemon.lock` 并报告，不要直接删除后强行启动。

## 卸载

```powershell
PowerShell -ExecutionPolicy Bypass -File deploy\windows\uninstall.ps1

# 连数据一起删除（服务配置 + 个人数据）
PowerShell -ExecutionPolicy Bypass -File deploy\windows\uninstall.ps1 -Purge

# 或：install.ps1 -Uninstall [-Purge]
```

卸载脚本会：停止并删除服务（exe 缺失时回退 `sc.exe delete`）、清理 **Machine 与 User 作用域**的 `KERVAN_SOCKET_DIR`、然后列出（或用 `-Purge` 删除）遗留数据：

- `C:\ProgramData\kervan` — 服务数据（config home、sockets；安装时自动加固，见第 2 步）
- `%USERPROFILE%\.kervan` — 你的个人数据（**没有 `-Purge` 绝不触碰**）
- `C:\Windows\System32\config\systemprofile\.kervan` — 早期安装遗留的 LocalSystem profile 数据（若存在）

## 日志说明

daemon 默认将运行日志输出到 `stderr`；在 Windows Service（或 `--daemon` 脱离终端启动）模式下，父进程/守护进程会把 `stderr` 写入 `<state root>\logs\daemon.log`（8 MiB 上限，最多保留 3 代 `.1`..`.3` 轮转）：

- 使用 `kervan doctor` 或 `health` RPC 查看实际日志文件位置与大小（`log_sink` / `log_path` / `log_bytes`）
- 服务启动/停止控制面错误仍记录在 **Event Viewer → Windows Logs → Application**
- 需要实时前台观察时，可直接前台启动而不加 `--daemon`：`kervan-core.exe`（`--daemon` 会重定向日志到 `<state root>\logs\daemon.log`）

## 故障排查

### 服务无法启动

1. **Event Viewer**：Windows Logs → Application，查找 KervanDaemon 相关错误。
2. `sc query KervanDaemon` — `STOPPED` 且 `WIN32_EXIT_CODE` 非零说明启动失败。
3. `sc qc KervanDaemon` — 确认 binPath 正确且包含 `--run-as-service`。
4. 前台直接运行定位问题：`.\kervan-core.exe --daemon`
5. `CurrentUser` 模式报 **1069** 或 **Event ID 7038 / 7000**（`The user name or password is incorrect`）：
   - **Windows Hello PIN 不是服务登录密码**：`CurrentUser` 模式需要真实的本地账户或 Microsoft 账户密码，不能输入 PIN。
   - 若账户启用了「无密码 Microsoft 账户 / 仅 Windows Hello 登录」，Windows 服务无法以该账户登录，请改用默认 `LocalSystem`。
   - 也可在 `services.msc` → **Kervan AI Coding Assistant** → **登录（Log On）** 选项卡重新输入真实密码并应用（系统会自动授予「作为服务登录」权限），或直接通过 `secpol.msc` 授予权限。

### 客户端连不上 daemon

1. 确认服务正在运行：`Get-Service KervanDaemon`
2. 确认**会合目录**里有 `kervan.json`（`LocalSystem` 模式在 `C:\ProgramData\kervan\sockets\`）。若没有：服务的环境变量未生效 —— 重跑 install.ps1 或重启后再试（机器级环境变量对服务可能要重启才生效；服务级 Environment 则每次启动都会读取）。
3. 确认你的终端是**新开的**（旧 shell 继承旧环境）。
4. 前台调试：先 `Stop-Service KervanDaemon`（前台 daemon 与服务争用同一机器全局管道），并在该 shell 中 `Remove-Item Env:\KERVAN_SOCKET_DIR` —— LocalSystem 安装后它是**机器级**变量，新 shell 会继承它，前台 daemon 会落在服务的会合目录而非 `%TEMP%\kervan-sockets`。

### 服务卡在 START_PENDING

服务宿主进程会拉起 `--daemon` 子进程；子进程启动失败会超时。检查 Event Viewer。

## Socket 路径说明

| 平台    | 会合目录（元数据）                                                                 | 传输                                       |
| ------- | ---------------------------------------------------------------------------------- | ------------------------------------------ |
| Windows | `KERVAN_SOCKET_DIR`，默认 `<TEMP>\kervan-sockets`                                  | 命名管道 `\\.\pipe\kervan-<socket 文件名>` |
| Linux   | `$XDG_RUNTIME_DIR/kervan-sockets`（固定 socket 为 `$XDG_RUNTIME_DIR/kervan.sock`） | UDS                                        |
| macOS   | `/tmp/kervan-sockets`                                                              | UDS                                        |

所有客户端（CLI、Web UI、Telegram Bot 等）与 daemon 在同一目录/管道上会合，共享会话状态。注意：管道名只由 socket 文件名派生（机器全局），会合目录决定的是**发现元数据**放哪里 —— 这正是 LocalSystem 陷阱的根源。

## 与其他客户端的兼容性

Kervan 采用**单 daemon + 多客户端**架构：

```
                    ┌──────────────┐
                    │ KervanDaemon │ (Windows Service / systemd / launchd)
                    │  (常驻进程)   │
                    └──────┬───────┘
                           │ IPC (Unix domain socket / Named pipe)
          ┌────────────────┼────────────────┐
          │                │                │
    ┌─────┴─────┐   ┌─────┴─────┐   ┌─────┴─────┐
    │  CLI      │   │  Web UI   │   │ Telegram  │
    │ (kervan)  │   │ (浏览器)  │   │   Bot     │
    └───────────┘   └───────────┘   └───────────┘
```

## 技术实现与已知限制

- 使用 [`windows-service`](https://crates.io/crates/windows-service) crate 与 Windows SCM 交互；服务宿主进程（管理 SCM 连接）+ `--daemon` 子进程。
- **停止是强制的**：SCM Stop 只置位服务宿主进程内的 shutdown 标志，宿主随后 `child.kill()`（`TerminateProcess`）——子进程的优雅持久化路径（`is_shutdown_requested`）在子进程内看不到该标志，依赖周期性保存兜底。（文档旧版声称"子进程优雅退出"，与代码不符，已更正；graceful 传播是 follow-up。）
- 服务宿主直接将子进程 stderr 重定向到状态根目录 `<state root>\logs\daemon.log`（`Stdio::null()` stdout），避免未排空管道阻塞。
- 服务根目录已加固（#831）：`install.ps1` 在创建子目录前把 `C:\ProgramData\kervan` 设为属主 `Administrators`、受保护 DACL（SYSTEM + Administrators 完全控制、`Users` 只读 `(OI)(CI)RX` 以保住发现元数据的用户会话扫描、关闭继承），拒绝 reparse point、外来属主目录与 junction 子目录；属主为 SYSTEM/Administrators 的已存在根目录原位加固。命名管道本身的 ACL 仍是默认（`perms.rs` 在 Windows 上是 no-op），`-RunAs CurrentUser` 的 `<TEMP>\kervan-sockets` 仍对 Users 可写 —— 多用户机器上这两处隔离是 follow-up。
- 条件编译：`#[cfg(target_os = "windows")]`，Linux/macOS 编译完全不受影响。

## 内置技能（Built-in skills，#372）

`install.ps1` 的第 2b 步会安装内置技能，与 Unix `install.sh` 调用**同一个**
子命令（不重复实现）：

```powershell
kervan-core.exe skills install --bundled --source <解压目录>\skills
```

- **来源**：优先 release zip 根目录的 `skills\`（由 `scripts/package-windows.ps1`
  打包，与 `kervan-core.exe` 同级）；仓库内运行时回退到 `.kervan\skills`。
- **目标**：`$env:KERVAN_HOME\skills`（默认 `$HOME\.kervan\skills`）。
  `LocalSystem` 模式下**额外**写入服务级根 `C:\ProgramData\kervan\home\.kervan\skills`，
  因为 daemon 进程读的是服务级 `KERVAN_HOME`（否则服务看不到任何技能）。
- **标记文件**：`<skills>\.kervan-bundled.json`
  （`{ version, skills: { <name>: { kind, sha256 } } }`）。它让
  `kervan-core skills status` 把这些条目报告为 `source: builtin`，也是**保护你编辑**的依据：
  内容与标记不符的技能会被**跳过**并备份到
  `skills\.bundled-backup\<时间戳>\<name>`，绝不会被静默覆盖。
- **`--force-bundled`**（等价 `--force`）：无视标记与编辑，先备份再覆盖：
  `kervan-core.exe skills install --bundled --source <解压目录>\skills --force-bundled`
- **降级行为**：找不到技能目录或子命令失败时，脚本用 `[!]` 警告说明
  「未安装内置技能 / 无标记 / 无溯源」并**继续**安装服务（服务注册不因此中断），
  摘要里的 `Skills:` 一行会显示实际写入的根目录。

### KERVAN_HOME 布局（含技能）

```
%USERPROFILE%\.kervan\            # 用户侧（CurrentUser 模式与服务共享）
  skills\                          # 内置技能 + 你自己写的技能
    .kervan-bundled.json           # 安装器标记（provenance）
    .bundled-backup\<ts>\          # 被保留的已编辑技能副本
    team-orchestration\SKILL.md
  config.json

C:\ProgramData\kervan\home\.kervan\   # LocalSystem 模式的服务级根（同样含 skills\）
```

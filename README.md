# Nons Plex 适配器

使用 Rust 和 Nons 通用 WASM Component Host 接入 Plex Media Server。

## 支持范围

- 通过服务器地址、`X-Plex-Token` 和可选音乐库名称或 ID 连接 Plex；留空时使用第一个音乐库。
- 搜索和浏览音乐库中的歌曲、专辑、艺人与音频歌单，提供详情和分页曲目。
- 读取喜欢歌曲，使用 Plex 5 星评分同步喜欢状态；支持查看喜欢的歌曲页。
- 创建、重命名、删除歌单及增删歌单曲目。
- 通过宿主内部封面引用解析 Plex 封面，`X-Plex-Token` 不进入曲目元数据或 WebView。
- 直接播放 Plex 原始音频文件，并在曲目自然播放结束后向 Plex 上报已播放。

连接成功后会作为媒体库提供者出现在 Nons 的“媒体库”页面。服务器地址与令牌属于连接凭据，由 Nons 账号管理器保存；适配器不写入配置或日志。

## 开发

```powershell
cargo fmt --all -- --check
cargo test --manifest-path Cargo.toml --locked
node scripts/build.mjs
```

构建产物位于 `dist/`：

- `manifest.json`
- `adapter.component.wasm`
- `License`
- `licenses/dependencies/License`

把 `dist/` 内文件放在 ZIP 根目录即可由 Nons 的适配器安装页导入，也可作为 GitHub Release 资产发布。

## 权限

- 系统能力：生成稳定的 Plex 客户端标识并访问宿主随机数能力。
- 账号凭据：保存当前 Plex 连接并向宿主提供账号记录。
- 状态：不使用。

HTTP 由 Nons 通用 Host 提供。Plex 访问令牌仅发送给配置的服务器及宿主受控的播放、封面读取流程。

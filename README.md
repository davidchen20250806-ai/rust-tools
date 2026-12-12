# Rust 极客工具箱（my-rust-worker）

基于 Rust + WebAssembly 的在线开发者工具箱，运行在 Cloudflare Workers 边缘网络上。
整个应用编译成一个 wasm 模块：`GET /` 直接返回内嵌的整页 SPA，页面上约 50 个工具全部通过
`POST /api/*` 调用同一个 Worker 完成计算，不依赖任何外部静态资源或数据库。

## 功能

| 分类 | 工具 |
| --- | --- |
| 开发 & 运维 | SQL 格式化、Cron 表达式、子网计算、文本对比、正则生成、Dockerfile、K8s YAML、Ansible、Nginx 配置、cURL |
| Linux 命令 | K8s 命令、ls、rsync、git、chmod、tar、ps、tcpdump、strace、iostat、nice、firewall-cmd、systemctl、find、awk、sed |
| 文本处理 | 假用户、Lorem、信用卡测试号、变量命名转换、文本转义、JSON、Base64、URL 编解码/解析、YAML↔TOML |
| 安全 & 加密 | MD5、JWT 解析、密码、Token、UUID、SSH 密钥（浏览器 WebCrypto 生成）、JS 混淆 |
| 视觉 & 其他 | 时间转换、颜色转换、二维码、单位换算、IP & 请求信息 |

## 代码结构

```
src/
├── lib.rs            # 唯一入口：Router + 所有 /api/* 路由（只做解包/转发）
├── html.rs           # 整页 SPA（HTML/CSS/JS 内嵌为 r####"..." 字符串）
├── models/           # 纯 serde DTO（按领域拆分，K8s 用 camelCase + 默认值）
├── utils.rs          # SQL/Cron/子网/JWT/正则/转义/颜色/时间/Nginx
├── system.rs         # 只生成命令字符串，绝不执行（tar/ps/git/tcpdump 等）
├── converters.rs     # 命名风格、单位换算、JS 混淆
└── generators.rs     # Lorem、假用户、测试信用卡、自定义正则
```

## 本地开发

```bash
# 编译并生成 build/（index.js + index_bg.wasm）
worker-build --release      # 或 cargo install worker-build@^0.7 后使用

# 本地起服务（http://127.0.0.1:8787）
wrangler dev
```

## 构建与部署

`wrangler.toml` 里配置了 `[build]`，所以 `wrangler dev` / `wrangler deploy` 会自动执行
`worker-build --release`，不需要手动跑 cargo。

部署前配置账号（**不再硬编码在 wrangler.toml 里**）：

```bash
cp .env.example .env        # 然后填入 CLOUDFLARE_ACCOUNT_ID
# 或者：export CLOUDFLARE_ACCOUNT_ID=xxxx
wrangler deploy
```

`.env` 与 `node_modules/`、`.wrangler/`、`build/` 都已在 `.gitignore` 中，不会提交。

## 测试

```bash
# 1) 静态一致性检查（秒级，不需要编译）：重复 id、菜单↔面板、前端↔后端接口配对
python3 scripts/check_ui.py

# 2) 端到端冒烟测试（需先启动 worker）
wrangler dev --port 8799 &
python3 scripts/smoke_test.py http://127.0.0.1:8799
# 覆盖首页渲染 + 全部 51 个 /api/* 接口（50 个 POST 工具接口 + ping），逐项断言返回内容和关键字段
```

## 排障

### 国内网络连不上

`wrangler` 命令报连接错误时，优先用代理而不是关闭 TLS 校验：

```bash
export HTTPS_PROXY=http://127.0.0.1:7890   # 换成自己的代理端口
npx wrangler whoami
```

### wrangler 报 `EPERM ... .wrangler/registry`

说明节点没有权限写入 `~/Library/Preferences/.wrangler`，把配置目录重定向即可：

```bash
XDG_CONFIG_HOME=/tmp/wrangler-config wrangler dev
```

## 参考

- `worker` crate 文档：<https://docs.rs/worker>
- workers-rs 项目：<https://github.com/cloudflare/workers-rs>

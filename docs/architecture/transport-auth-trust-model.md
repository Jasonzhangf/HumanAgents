# 传输层授权与本地信任模型

## 现状（有意省略）

`crates/ha-server/src/auth.rs` 中唯一的生产 `AuthPolicy` 实现是 `AllowAllPolicy`：

- `authenticate` 只被动提取可选的 `x-ha-principal`、`x-ha-node-id` 与 `Authorization: Bearer` 存在标记，注入 `RequestIdentity`；
- `authorize` 恒返回 `Ok(())`，`cors_and_auth_middleware` 只做 CORS 与身份注入，不做路由级裁决。

这是本地单用户 daemon 信任模型下的**有意省略**，不是遗漏。`DenyAllPolicy` 仅用于测试。

## 仍然生效的业务门

- 任务/工单等写入口会下探到内核准入（如 `POST /api/tasks` 经 `CreateTrustLevel::External`）；
- ACP、聚合资源操作、查询表与 ZTerm bridge 等业务调用点自行调用
  `ha_config::authorize_route_permission`（`acp.rs`、`routes/resource_op.rs`、`routes/query_table.rs`、`zterm_bridge.rs`）。

## `ROUTE_PERMISSION_MATRIX_TABLE` 的 HTTP 通道定位

`crates/ha-config/src/route_permission_table.rs` 的 `ROUTE_PERMISSION_MATRIX_TABLE` 中
`http_api` / `http_gateway` 两个通道，目前只在 `ha-server` 的契约测试里被断言
（校验 `HTTP_PROTOCOL_ROUTE_TABLE`、`HTTP_UI_OP_CONTRACT_TABLE` 无漂移），**不参与运行时中间件裁决**。
`HTTP_PROTOCOL_ROUTE_TABLE` 的 `guard` 字段只在 `/api/system` 的 schema 输出中出现。
评审与文档不得把它描述为已强制的运行时 ACL。

## 未来引入多用户 / 远程暴露时的落点

1. 在 `cors_and_auth_middleware` 的 `authenticate` 之后，根据请求路径/方法取得对应 guard 令牌并调用
   `authorize_route_permission`（或等价的表驱动执行点）；
2. 用真实的 `AuthPolicy` 实现替换 `AllowAllPolicy`；
3. 更新本文件，把「有意省略」改为「矩阵已执行」。

# Temporary protocol fallbacks

Protocol: **13**. The build fails on a protocol change until this inventory has
been handled. Remove the listed shims and their compatibility-only tests before
retiring the guard in `src/lib.rs`; do not just change its expected version.

Mark each temporary branch `COMPAT(v13): <id>` so its callers can be found with
`rg 'COMPAT\(v13\)'`. Add new fallbacks here when adding their implementation.
Reserved wire ordinals are not fallback branches and must not be deleted casually.
Local database migrations and backup readers are independent of protocol versions.

No fallbacks are open.

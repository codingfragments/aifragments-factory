use std::collections::BTreeMap;
use std::process::Stdio;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use factory_domain::{PluginEnvValueKind, classify_plugin_env_value, is_valid_plugin_env_key};
use tokio::io::AsyncReadExt;
use tokio::process::Command;

use crate::{PluginError, PluginResult};

const DEFAULT_ENV_CACHE_TTL: Duration = Duration::from_secs(60);
const DEFAULT_CMD_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_CMD_STDOUT_BYTES: usize = 8 * 1024;

#[derive(Debug, Clone)]
struct CachedEnvValue {
    value: String,
    expires_at: Instant,
}

/// Cancellation-safe RAII guard ensuring BOTH the spawned process group AND the detached
/// stderr reader task are terminated/aborted on timeout, overflow, error, OR future cancellation!
struct ResolverProcessGuard {
    pid: Option<u32>,
    stderr_abort: Option<tokio::task::AbortHandle>,
    disarmed: bool,
}

impl ResolverProcessGuard {
    fn new(pid: Option<u32>, stderr_abort: tokio::task::AbortHandle) -> Self {
        Self {
            pid,
            stderr_abort: Some(stderr_abort),
            disarmed: false,
        }
    }

    fn kill_group_and_abort(&mut self) {
        if let Some(abort) = self.stderr_abort.take() {
            abort.abort();
        }
        #[cfg(unix)]
        if let Some(pid) = self.pid.take()
            && pid > 0
        {
            // SAFETY: `pid` is the process-group leader created via `process_group(0)`.
            unsafe {
                libc::kill(-(pid as libc::pid_t), libc::SIGKILL);
            }
        }
    }

    fn disarm(&mut self) {
        self.disarmed = true;
        if let Some(abort) = self.stderr_abort.take() {
            abort.abort();
        }
    }
}

impl Drop for ResolverProcessGuard {
    fn drop(&mut self) {
        if !self.disarmed {
            self.kill_group_and_abort();
        }
    }
}

/// Lazy, TTL-cached, secret-safe resolver for local plugin profile `env:` maps (Phase D6).
///
/// Supports:
/// - `"!<command>"` -> executes via local shell with 5s timeout & 8 KiB stdout cap
/// - `"env:<VAR>"`  -> reads `<VAR>` from the Coordinator process environment
/// - plain string   -> literal value
///
/// Resolved values live ONLY in volatile memory (short TTL cache) and are injected strictly into
/// the plugin child process environment via `Command::envs` — never CLI argv, SQLite, or HTTP API!
#[derive(Debug)]
pub struct PluginEnvResolver {
    ttl: Duration,
    cmd_timeout: Duration,
    cache: Mutex<BTreeMap<(String, String, String), CachedEnvValue>>,
}

impl Default for PluginEnvResolver {
    fn default() -> Self {
        Self::new()
    }
}

impl PluginEnvResolver {
    pub fn new() -> Self {
        Self {
            ttl: DEFAULT_ENV_CACHE_TTL,
            cmd_timeout: DEFAULT_CMD_TIMEOUT,
            cache: Mutex::new(BTreeMap::new()),
        }
    }

    pub fn with_ttl(mut self, ttl: Duration) -> Self {
        self.ttl = ttl;
        self
    }

    pub fn with_cmd_timeout(mut self, timeout: Duration) -> Self {
        self.cmd_timeout = timeout;
        self
    }

    /// Clear cached `!command` outputs for `plugin_id` (used by `POST /api/plugins/{id}/test`).
    pub fn invalidate_plugin(&self, plugin_id: &str) {
        if let Ok(mut guard) = self.cache.lock() {
            guard.retain(|(pid, _, _), _| pid != plugin_id);
        }
    }

    pub async fn resolve_all(
        &self,
        plugin_id: &str,
        specs: &BTreeMap<String, String>,
        force_refresh: bool,
    ) -> PluginResult<BTreeMap<String, String>> {
        if force_refresh {
            self.invalidate_plugin(plugin_id);
        }
        let mut resolved = BTreeMap::new();
        for (key, raw_spec) in specs {
            if !is_valid_plugin_env_key(key) {
                return Err(PluginError::Protocol {
                    plugin_id: plugin_id.to_string(),
                    reason: format!("forbidden or invalid plugin env key `{key}`"),
                });
            }
            let val = match classify_plugin_env_value(raw_spec) {
                PluginEnvValueKind::Literal => raw_spec.clone(),
                PluginEnvValueKind::EnvPassthrough => {
                    let var_name = raw_spec.strip_prefix("env:").unwrap_or("").trim();
                    if !is_valid_plugin_env_key(var_name) {
                        return Err(PluginError::Protocol {
                            plugin_id: plugin_id.to_string(),
                            reason: format!(
                                "env `{key}` references invalid host variable `{var_name}`"
                            ),
                        });
                    }
                    std::env::var(var_name).map_err(|_| PluginError::Protocol {
                        plugin_id: plugin_id.to_string(),
                        reason: format!(
                            "required host environment variable `{var_name}` for plugin env `{key}` is not set"
                        ),
                    })?
                }
                PluginEnvValueKind::Command => {
                    let cmd_str = raw_spec[1..].trim();
                    if cmd_str.is_empty() {
                        return Err(PluginError::Protocol {
                            plugin_id: plugin_id.to_string(),
                            reason: format!("env `{key}` has an empty `!command` resolver"),
                        });
                    }
                    self.resolve_command_cached(plugin_id, key, cmd_str).await?
                }
            };
            resolved.insert(key.clone(), val);
        }
        Ok(resolved)
    }

    async fn resolve_command_cached(
        &self,
        plugin_id: &str,
        env_key: &str,
        cmd_str: &str,
    ) -> PluginResult<String> {
        let cache_key = (
            plugin_id.to_string(),
            env_key.to_string(),
            cmd_str.to_string(),
        );
        if !self.ttl.is_zero()
            && let Ok(guard) = self.cache.lock()
            && let Some(entry) = guard.get(&cache_key)
            && Instant::now() < entry.expires_at
        {
            return Ok(entry.value.clone());
        }

        let val = self
            .run_resolver_command(plugin_id, env_key, cmd_str)
            .await?;

        if !self.ttl.is_zero()
            && let Ok(mut guard) = self.cache.lock()
        {
            guard.insert(
                cache_key,
                CachedEnvValue {
                    value: val.clone(),
                    expires_at: Instant::now() + self.ttl,
                },
            );
        }
        Ok(val)
    }

    async fn run_resolver_command(
        &self,
        plugin_id: &str,
        env_key: &str,
        cmd_str: &str,
    ) -> PluginResult<String> {
        #[cfg(unix)]
        let mut command = {
            let mut c = Command::new("sh");
            c.arg("-c").arg(cmd_str);
            // Isolate into its own process group so timeout kills BOTH the shell AND all descendants!
            c.process_group(0);
            c
        };
        #[cfg(windows)]
        let mut command = {
            let mut c = Command::new("cmd");
            c.arg("/C").arg(cmd_str);
            c
        };

        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| PluginError::Protocol {
                plugin_id: plugin_id.to_string(),
                reason: format!("failed to spawn `!command` resolver for env `{env_key}`: {e}"),
            })?;
        let child_pid = child.id();

        let mut stdout = child.stdout.take().ok_or_else(|| PluginError::Protocol {
            plugin_id: plugin_id.to_string(),
            reason: format!("`!command` resolver stdout unavailable for env `{env_key}`"),
        })?;
        let mut stderr = child.stderr.take().ok_or_else(|| PluginError::Protocol {
            plugin_id: plugin_id.to_string(),
            reason: format!("`!command` resolver stderr unavailable for env `{env_key}`"),
        })?;

        let stderr_task = tokio::spawn(async move {
            let mut sink = Vec::new();
            let mut chunk = [0u8; 1024];
            while let Ok(n) = stderr.read(&mut chunk).await {
                if n == 0 {
                    break;
                }
                if sink.len() < 4096 {
                    let take = (4096 - sink.len()).min(n);
                    sink.extend_from_slice(&chunk[..take]);
                }
            }
            sink.len()
        });
        let mut proc_guard = ResolverProcessGuard::new(child_pid, stderr_task.abort_handle());

        let pid_owned = plugin_id.to_string();
        let key_owned = env_key.to_string();
        let run_fut = async {
            let mut out = Vec::new();
            let mut chunk = [0u8; 1024];
            let mut overflowed = false;
            loop {
                let n = stdout
                    .read(&mut chunk)
                    .await
                    .map_err(|e| PluginError::Protocol {
                        plugin_id: pid_owned.clone(),
                        reason: format!(
                            "failed reading `!command` stdout for env `{key_owned}`: {e}"
                        ),
                    })?;
                if n == 0 {
                    break;
                }
                if out.len().saturating_add(n) > MAX_CMD_STDOUT_BYTES {
                    overflowed = true;
                    break;
                }
                out.extend_from_slice(&chunk[..n]);
            }

            if overflowed {
                proc_guard.kill_group_and_abort();
                let _ = child.kill().await;
                let _ = child.wait().await;
                proc_guard.disarm();
                return Err(PluginError::Protocol {
                    plugin_id: pid_owned,
                    reason: format!(
                        "`!command` resolver for env `{key_owned}` exceeded {MAX_CMD_STDOUT_BYTES}-byte stdout cap"
                    ),
                });
            }

            let status = child.wait().await.map_err(|e| PluginError::Protocol {
                plugin_id: pid_owned.clone(),
                reason: format!("`!command` wait failed for env `{key_owned}`: {e}"),
            })?;
            let _stderr_len = stderr_task.await.unwrap_or(0);

            if !status.success() {
                // Intentionally omit command text and stderr content so secrets/tokens are never echoed!
                return Err(PluginError::Protocol {
                    plugin_id: pid_owned,
                    reason: format!(
                        "`!command` resolver for env `{key_owned}` exited with code {:?} (output redacted)",
                        status.code()
                    ),
                });
            }

            let text = String::from_utf8(out).map_err(|_| PluginError::Protocol {
                plugin_id: pid_owned.clone(),
                reason: format!(
                    "`!command` resolver for env `{key_owned}` emitted non-UTF-8 bytes"
                ),
            })?;
            let trimmed = text.trim_end_matches(['\r', '\n']).to_string();
            if trimmed.is_empty() {
                return Err(PluginError::Protocol {
                    plugin_id: pid_owned,
                    reason: format!(
                        "`!command` resolver for env `{key_owned}` returned empty output"
                    ),
                });
            }
            if trimmed.bytes().any(|b| b == 0) {
                return Err(PluginError::Protocol {
                    plugin_id: pid_owned,
                    reason: format!(
                        "`!command` resolver for env `{key_owned}` output contained NUL byte"
                    ),
                });
            }
            proc_guard.disarm();
            Ok(trimmed)
        };

        match tokio::time::timeout(self.cmd_timeout, run_fut).await {
            Ok(res) => res,
            Err(_) => {
                // Dropping `run_fut` above ALREADY invoked `ResolverProcessGuard::drop` killing
                // `-pgid` and aborting `stderr_task`; explicitly reap child here before returning!
                let _ = child.kill().await;
                let _ = child.wait().await;
                Err(PluginError::Timeout {
                    plugin_id: plugin_id.to_string(),
                    timeout_ms: self.cmd_timeout.as_millis() as u64,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[tokio::test]
    async fn resolves_command_with_ttl_cache_and_force_refresh() {
        let dir = std::env::temp_dir().join(format!(
            "factory-env-res-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let counter_file = dir.join("count.txt");
        let cmd = format!(
            "!c=$(cat '{}' 2>/dev/null || echo 0); c=$((c+1)); echo $c > '{}'; echo tok-$c",
            counter_file.display(),
            counter_file.display()
        );
        let specs = BTreeMap::from([
            ("GH_TOKEN".to_string(), cmd),
            ("GITHUB_HOST".to_string(), "github.com".to_string()),
        ]);

        let resolver = PluginEnvResolver::new().with_ttl(Duration::from_secs(30));
        let first = resolver
            .resolve_all("gh-personal", &specs, false)
            .await
            .unwrap();
        let second = resolver
            .resolve_all("gh-personal", &specs, false)
            .await
            .unwrap();
        assert_eq!(first["GH_TOKEN"], "tok-1");
        assert_eq!(
            second["GH_TOKEN"], "tok-1",
            "TTL cache should avoid re-running command"
        );
        assert_eq!(first["GITHUB_HOST"], "github.com");

        let refreshed = resolver
            .resolve_all("gh-personal", &specs, true)
            .await
            .unwrap();
        assert_eq!(
            refreshed["GH_TOKEN"], "tok-2",
            "force_refresh must invalidate TTL cache"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn rejects_oversized_stdout_timeout_and_redacts_failing_command_errors() {
        let resolver = PluginEnvResolver::new().with_cmd_timeout(Duration::from_millis(200));

        // 1. Failing command with secret on stderr must NOT leak stderr into error string!
        let fail_specs = BTreeMap::from([(
            "GH_TOKEN".to_string(),
            "!echo SUPER_SECRET_STDERR >&2; exit 2".to_string(),
        )]);
        let err = resolver
            .resolve_all("p1", &fail_specs, false)
            .await
            .unwrap_err()
            .to_string();
        assert!(!err.contains("SUPER_SECRET_STDERR"));
        assert!(err.contains("redacted"));

        // 2. Oversized stdout (> 8 KiB) fails closed
        let big_specs = BTreeMap::from([(
            "GH_TOKEN".to_string(),
            "!head -c 16384 /dev/zero | tr '\\0' 'a'".to_string(),
        )]);
        let big_err = resolver
            .resolve_all("p1", &big_specs, false)
            .await
            .unwrap_err()
            .to_string();
        assert!(big_err.contains("stdout cap"));

        // 3. Timeout kills the entire subprocess group (shell + descendant `sleep`) cleanly,
        //    strictly requiring the PID file to exist and parse (never silently skipping)!
        #[cfg(unix)]
        {
            let pid_file = std::env::temp_dir().join(format!(
                "factory-env-pgid-{}.pid",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            let slow_specs = BTreeMap::from([(
                "GH_TOKEN".to_string(),
                format!("!sleep 30 & echo $! > '{}'; wait", pid_file.display()),
            )]);
            let slow_resolver =
                PluginEnvResolver::new().with_cmd_timeout(Duration::from_millis(400));
            let slow_err = slow_resolver
                .resolve_all("p1", &slow_specs, false)
                .await
                .unwrap_err();
            assert!(matches!(slow_err, PluginError::Timeout { .. }));
            tokio::time::sleep(Duration::from_millis(80)).await;
            let pid_str = std::fs::read_to_string(&pid_file)
                .expect("descendant PID file MUST exist to verify process-group cleanup");
            let desc_pid: libc::pid_t = pid_str
                .trim()
                .parse()
                .expect("descendant PID must parse as integer");
            let alive = unsafe { libc::kill(desc_pid, 0) } == 0;
            assert!(
                !alive,
                "descendant process {desc_pid} must be terminated on resolver timeout!"
            );
            let _ = std::fs::remove_file(&pid_file);
        }

        // 4. Future cancellation (dropping an in-flight resolver future) ALSO kills the process group!
        #[cfg(unix)]
        {
            let pid_file = std::env::temp_dir().join(format!(
                "factory-env-cancel-{}.pid",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            let cancel_specs = BTreeMap::from([(
                "GH_TOKEN".to_string(),
                format!("!sleep 30 & echo $! > '{}'; wait", pid_file.display()),
            )]);
            let cancel_resolver =
                Arc::new(PluginEnvResolver::new().with_cmd_timeout(Duration::from_secs(10)));
            let r_clone = Arc::clone(&cancel_resolver);
            let handle = tokio::spawn(async move {
                let _ = r_clone.resolve_all("p-cancel", &cancel_specs, false).await;
            });
            // Poll briefly until the shell writes its descendant PID, then cancel the task!
            let mut desc_pid_opt = None;
            for _ in 0..40 {
                if let Ok(s) = std::fs::read_to_string(&pid_file)
                    && let Ok(p) = s.trim().parse::<libc::pid_t>()
                {
                    desc_pid_opt = Some(p);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            let desc_pid =
                desc_pid_opt.expect("descendant PID must be written before cancellation");
            handle.abort();
            let _ = handle.await;
            tokio::time::sleep(Duration::from_millis(80)).await;
            let alive = unsafe { libc::kill(desc_pid, 0) } == 0;
            assert!(
                !alive,
                "descendant process {desc_pid} must be terminated when resolver future is cancelled!"
            );
            let _ = std::fs::remove_file(&pid_file);
        }

        // 5. Non-zero exit AFTER spawning a detached-stdio descendant ALSO kills the process group!
        #[cfg(unix)]
        {
            let pid_file = std::env::temp_dir().join(format!(
                "factory-env-err-exit-{}.pid",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            let err_specs = BTreeMap::from([(
                "GH_TOKEN".to_string(),
                format!(
                    "!sleep 30 >/dev/null 2>&1 </dev/null & echo $! > '{}'; exit 3",
                    pid_file.display()
                ),
            )]);
            let err_res = PluginEnvResolver::new()
                .with_cmd_timeout(Duration::from_secs(2))
                .resolve_all("p-err-exit", &err_specs, false)
                .await;
            assert!(err_res.is_err());
            tokio::time::sleep(Duration::from_millis(80)).await;
            let pid_str = std::fs::read_to_string(&pid_file)
                .expect("descendant PID file must exist after non-zero exit");
            let desc_pid: libc::pid_t = pid_str
                .trim()
                .parse()
                .expect("descendant PID must parse as integer");
            let alive = unsafe { libc::kill(desc_pid, 0) } == 0;
            assert!(
                !alive,
                "descendant process {desc_pid} must be terminated on non-zero resolver exit!"
            );
            let _ = std::fs::remove_file(&pid_file);
        }
    }
}

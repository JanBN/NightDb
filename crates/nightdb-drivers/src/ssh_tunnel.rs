use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::BytesMut;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OnceCell, watch};

use nightdb_core::changes::RowChange;
use nightdb_core::driver::{DbDriver, DbError, DbResult};
use nightdb_core::model::{
    ConnectionConfig, DatabaseSchema, DbKind, QueryResult, SshAuthMethod, SshTunnelConfig,
    TableInfo, TableQuery,
};

use crate::create_direct_driver;

/// Active local TCP port-forwarding tunnel over an SSH connection.
/// Dropping this struct stops the listener and closes the SSH client.
pub struct SshTunnel {
    pub local_port: u16,
    shutdown: watch::Sender<bool>,
}

impl Drop for SshTunnel {
    fn drop(&mut self) {
        let _ = self.shutdown.send(true);
    }
}

impl SshTunnel {
    pub async fn open(
        ssh: &SshTunnelConfig,
        target_host: &str,
        target_port: u16,
    ) -> DbResult<Self> {
        let ssh_host = ssh.host.trim();
        let ssh_user = ssh.username.trim();
        if ssh_host.is_empty() {
            return Err(DbError::Connection("SSH host is required".into()));
        }
        if ssh_user.is_empty() {
            return Err(DbError::Connection("SSH username is required".into()));
        }

        let ssh_port = ssh.effective_port();
        let socket = tokio::time::timeout(
            Duration::from_secs(15),
            TcpStream::connect((ssh_host, ssh_port)),
        )
        .await
        .map_err(|_| {
            DbError::Connection(format!("SSH connection timed out ({ssh_host}:{ssh_port})"))
        })?
        .map_err(|e| {
            DbError::Connection(format!("SSH TCP connect failed ({ssh_host}:{ssh_port}): {e}"))
        })?;

        let config = makiko::ClientConfig::default();
        let (client, mut client_rx, client_fut) = makiko::Client::open(socket, config)
            .map_err(|e| DbError::Connection(format!("SSH client init failed: {e}")))?;

        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

        let mut fut_shutdown = shutdown_rx.clone();
        tokio::spawn(async move {
            tokio::select! {
                _ = client_fut => {}
                _ = async {
                    while fut_shutdown.changed().await.is_ok() {
                        if *fut_shutdown.borrow() {
                            break;
                        }
                    }
                } => {}
            }
        });

        tokio::spawn(async move {
            while let Ok(Some(event)) = client_rx.recv().await {
                if let makiko::ClientEvent::ServerPubkey(_pubkey, accept) = event {
                    accept.accept();
                }
            }
        });

        match ssh.auth_method {
            SshAuthMethod::Password => {
                let res = client
                    .auth_password(ssh_user.to_string(), ssh.password.clone())
                    .await
                    .map_err(|e| DbError::Connection(format!("SSH password auth error: {e}")))?;
                match res {
                    makiko::AuthPasswordResult::Success => {}
                    makiko::AuthPasswordResult::ChangePassword(_) => {
                        return Err(DbError::Connection(
                            "SSH server requested password change".into(),
                        ));
                    }
                    makiko::AuthPasswordResult::Failure(_) => {
                        return Err(DbError::Connection(
                            "SSH password authentication rejected".into(),
                        ));
                    }
                }
            }
            SshAuthMethod::PrivateKey => {
                let key_path = ssh.private_key_path.trim();
                if key_path.is_empty() {
                    return Err(DbError::Connection(
                        "SSH private key path is required".into(),
                    ));
                }
                let key_bytes = std::fs::read(key_path).map_err(|e| {
                    DbError::Connection(format!("Failed to read SSH key '{key_path}': {e}"))
                })?;
                let privkey =
                    makiko::keys::decode_pem_privkey(&key_bytes, ssh.passphrase.as_bytes())
                        .map_err(|e| {
                            DbError::Connection(format!(
                                "Failed to decode SSH key '{key_path}': {e}"
                            ))
                        })?;

                let supported_algos = client.auth_pubkey_algo_names().ok().flatten();
                let algo = privkey
                    .pubkey()
                    .algos()
                    .into_iter()
                    .find(|a| {
                        supported_algos
                            .as_ref()
                            .is_none_or(|list| list.iter().any(|name| name == a.name))
                    })
                    .ok_or_else(|| {
                        DbError::Connection("No compatible SSH public key algorithm".into())
                    })?;

                let res = client
                    .auth_pubkey(ssh_user.to_string(), privkey, algo)
                    .await
                    .map_err(|e| {
                        DbError::Connection(format!("SSH public key auth error: {e}"))
                    })?;
                if !matches!(res, makiko::AuthPubkeyResult::Success) {
                    return Err(DbError::Connection(
                        "SSH public key authentication rejected".into(),
                    ));
                }
            }
        }

        let listener = TcpListener::bind(("127.0.0.1", 0)).await.map_err(|e| {
            DbError::Connection(format!("Failed to bind local SSH tunnel port: {e}"))
        })?;
        let local_port = listener
            .local_addr()
            .map_err(|e| {
                DbError::Connection(format!("Failed to read local tunnel address: {e}"))
            })?
            .port();

        let target_host = target_host.to_string();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    accepted = listener.accept() => {
                        let Ok((socket, peer_addr)) = accepted else {
                            break;
                        };
                        let client = client.clone();
                        let target_host = target_host.clone();
                        tokio::spawn(async move {
                            let Ok((tunnel, tunnel_rx)) = client
                                .connect_tunnel(
                                    makiko::ChannelConfig::default(),
                                    (target_host, target_port),
                                    (peer_addr.ip().to_string(), peer_addr.port()),
                                )
                                .await
                            else {
                                return;
                            };
                            let _ = forward_tunnel_socket(tunnel, tunnel_rx, socket).await;
                        });
                    }
                }
            }
            let _ = client.disconnect(makiko::DisconnectError::by_app());
        });

        Ok(Self {
            local_port,
            shutdown: shutdown_tx,
        })
    }
}

async fn forward_tunnel_socket(
    tunnel: makiko::Tunnel,
    mut tunnel_rx: makiko::TunnelReceiver,
    socket: TcpStream,
) -> Result<(), std::io::Error> {
    let (mut socket_read, mut socket_write) = socket.into_split();

    let to_tunnel = tokio::spawn(async move {
        let mut buf = BytesMut::with_capacity(16 * 1024);
        while socket_read.read_buf(&mut buf).await? != 0 {
            if tunnel.send_data(buf.split().freeze()).await.is_err() {
                break;
            }
        }
        let _ = tunnel.send_eof().await;
        Ok::<_, std::io::Error>(())
    });

    let to_socket = tokio::spawn(async move {
        while let Ok(Some(event)) = tunnel_rx.recv().await {
            match event {
                makiko::TunnelEvent::Data(mut data) => {
                    socket_write.write_all_buf(&mut data).await?;
                }
                makiko::TunnelEvent::Eof => break,
                _ => {}
            }
        }
        let _ = socket_write.shutdown().await;
        Ok::<_, std::io::Error>(())
    });

    let _ = tokio::try_join!(to_tunnel, to_socket);
    Ok(())
}

/// Wraps any TCP-based `DbDriver` behind an on-demand SSH tunnel.
pub struct SshTunneledDriver {
    config: ConnectionConfig,
    inner: OnceCell<(Arc<dyn DbDriver>, SshTunnel)>,
}

impl SshTunneledDriver {
    pub fn new(config: ConnectionConfig) -> Self {
        Self {
            config,
            inner: OnceCell::new(),
        }
    }

    pub(crate) async fn ensure(&self) -> DbResult<&Arc<dyn DbDriver>> {
        let (driver, _) = self
            .inner
            .get_or_try_init(|| async {
                let target_host = if self.config.host.trim().is_empty() {
                    "127.0.0.1"
                } else {
                    self.config.host.trim()
                };
                let target_port = if self.config.port == 0 {
                    self.config.kind.default_port()
                } else {
                    self.config.port
                };
                let tunnel = SshTunnel::open(&self.config.ssh, target_host, target_port).await?;
                let mut tunneled_cfg = self.config.clone();
                tunneled_cfg.host = "127.0.0.1".to_string();
                tunneled_cfg.port = tunnel.local_port;
                tunneled_cfg.ssh.enabled = false;
                let driver = create_direct_driver(&tunneled_cfg)?;
                Ok::<_, DbError>((driver, tunnel))
            })
            .await?;
        Ok(driver)
    }
}

#[async_trait]
impl DbDriver for SshTunneledDriver {
    fn kind(&self) -> DbKind {
        self.config.kind
    }

    async fn list_databases(&self) -> DbResult<Vec<String>> {
        self.ensure().await?.list_databases().await
    }

    async fn list_database_sizes(&self) -> DbResult<std::collections::HashMap<String, u64>> {
        self.ensure().await?.list_database_sizes().await
    }

    async fn list_schema(&self) -> DbResult<DatabaseSchema> {
        self.ensure().await?.list_schema().await
    }

    async fn fetch_table(&self, query: &TableQuery) -> DbResult<QueryResult> {
        self.ensure().await?.fetch_table(query).await
    }

    async fn count_table(&self, query: &TableQuery) -> DbResult<u64> {
        self.ensure().await?.count_table(query).await
    }

    async fn execute_script(&self, sql: &str, max_rows: usize) -> DbResult<Vec<QueryResult>> {
        self.ensure().await?.execute_script(sql, max_rows).await
    }

    async fn execute_read_only(&self, sql: &str, max_rows: usize) -> DbResult<Vec<QueryResult>> {
        self.ensure().await?.execute_read_only(sql, max_rows).await
    }

    async fn execute_script_with_tx(
        &self,
        sql: &str,
        max_rows: usize,
        use_transaction: bool,
    ) -> DbResult<Vec<QueryResult>> {
        self.ensure()
            .await?
            .execute_script_with_tx(sql, max_rows, use_transaction)
            .await
    }

    async fn begin_transaction(
        &self,
    ) -> DbResult<Arc<dyn nightdb_core::driver::TransactionSession>> {
        self.ensure().await?.begin_transaction().await
    }

    async fn apply_changes(
        &self,
        schema: Option<&str>,
        table: &str,
        changes: &[RowChange],
    ) -> DbResult<u64> {
        self.ensure()
            .await?
            .apply_changes(schema, table, changes)
            .await
    }

    async fn table_ddl(&self, table: &TableInfo) -> DbResult<String> {
        self.ensure().await?.table_ddl(table).await
    }

    async fn cancel(&self) {
        if let Some((driver, _)) = self.inner.get() {
            driver.cancel().await;
        }
    }

    fn as_any(&self) -> Option<&dyn std::any::Any> {
        Some(self)
    }
}

use super::*;

impl Support {
    pub async fn restart_server(&mut self) -> anyhow::Result<()> {
        self.stop_server().await;
        let port = self.base.rsplit_once(':').context("server port missing")?.1.parse()?;
        self.server_options.port = Some(port);
        let (home, server, base) = start_server_with_options(
            &bundle_dir()?, &self.database.url, &self.client, &self.server_options,
        ).await?;
        let watchdog = Watchdog::install(std::process::id(), &[server.pid(), self._driver.pid()], home.path())?;
        self._server = server;
        self._watchdog = watchdog;
        self._home = home;
        self.base = base;
        Ok(())
    }
}

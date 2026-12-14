//! Core-owned session arguments for the pinned remote ABI. Guest input can
//! never supply a session, an endpoint name, a stream token or a directory.
use super::*;

pub struct Services(Arc<DesktopRemote>);

pub struct Scope<'a> {
    pub id: &'a str,
    pub workspace: &'a Path,
    pub cwd: &'a Path,
}

#[derive(Clone, Copy)]
pub enum Identity {
    Agent,
    Id,
}

pub struct Endpoint {
    pub service: &'static str,
    pub method: &'static str,
    pub identity: Identity,
}

impl Scope<'_> {
    fn request(&self, target: Endpoint, params: Vec<Value>) -> io::Result<Value> {
        if self.id.is_empty() || !self.workspace.is_absolute() || !self.cwd.is_absolute() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let identity = match target.identity {
            Identity::Agent => "agent",
            Identity::Id => "id",
        };
        Ok(
            json!({"service":target.service, "method":target.method, "params":params,
            "session":{"id":self.id,"workspace":self.workspace,"cwd":self.cwd,"identity":identity}}),
        )
    }
}

impl Services {
    pub async fn open(
        runtime: crate::PluginRuntime,
        executable: &Path,
        home: &Path,
        services: &[&'static str],
    ) -> io::Result<Self> {
        let graph = runtime.graph.session(home, services)?;
        if graph.imports.is_empty()
            || graph
                .imports
                .iter()
                .any(|key| !matches!(*key, "workingDirectory" | "sandboxPolicy"))
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let token = next_token();
        let host = runtime
            .acquire(executable, &home.join("official-desktop"))
            .await?;
        let graph = host.services().session(home, services)?;
        let plan = json!({"token":token,"grants":graph.grants,"services":services,
            "imports":[],"projected":graph.imports,"sessionScope":true});
        let profile = DesktopProfile {
            host,
            token,
            plan,
            roster: None,
        };
        profile.host.mount(&profile.plan).await?;
        Ok(Self(Arc::new(DesktopRemote(profile))))
    }

    pub async fn call(
        &self,
        scope: &Scope<'_>,
        target: Endpoint,
        params: Vec<Value>,
    ) -> io::Result<Value> {
        let mut request = scope.request(target, params)?;
        request["withSignal"] = json!(true);
        self.0
            .0
            .request("profile/call", request, Duration::from_secs(30))
            .await
    }

    pub fn connect(
        &self,
        scope: &Scope<'_>,
        target: Endpoint,
        params: Vec<Value>,
    ) -> io::Result<Connection> {
        let mut request = scope.request(target, params)?;
        let channel = next_token();
        request["token"] = json!(self.0.0.token);
        request["channel"] = json!(channel);
        let stream = self.0.0.host.stream(self.0.clone(), request)?;
        Ok(Connection {
            stream,
            channel,
            owner: self.0.clone(),
        })
    }

    pub async fn close(self) -> io::Result<()> {
        Arc::try_unwrap(self.0)
            .map_err(|_| io::ErrorKind::WouldBlock)?
            .close()
            .await
    }
}

pub struct Connection {
    pub stream: crate::DesktopStream,
    channel: String,
    owner: Arc<DesktopRemote>,
}

impl Connection {
    /// Send after receiving the first item from this connection.
    pub async fn send(&self, item: Value) -> io::Result<()> {
        let profile = &self.owner.0;
        let result = profile
            .host
            .request(
                "profile/input",
                json!({"token":profile.token,"channel":self.channel,"item":item}),
            )
            .await?;
        if result != true {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Identity::*;

    fn terminal(method: &'static str, identity: Identity) -> Endpoint {
        Endpoint {
            service: "terminalController",
            method,
            identity,
        }
    }

    #[test]
    fn session_imports_are_private() {
        let runtime = crate::PluginRuntime::new(&[]).unwrap();
        let home = Path::new(".");
        assert!(
            runtime
                .graph
                .resolve(home, &["terminalController"])
                .is_err()
        );
        let plan = runtime
            .graph
            .session(home, &["terminalController"])
            .unwrap();
        assert_eq!(plan.grants.len(), 3);
        assert_eq!(plan.imports, ["sandboxPolicy", "workingDirectory"].into());
    }

    #[tokio::test]
    #[ignore = "requires pinned Windows Desktop and ConPTY"]
    async fn installed_session_remote_without_host() -> io::Result<()> {
        let exe = std::path::PathBuf::from(std::env::var_os("DSHR_LOCKED_DESKTOP_TEST").unwrap());
        let runtime = crate::PluginRuntime::new(&[])?;
        let home = std::env::temp_dir().join(format!(
            "dshr-session-{}-{}",
            std::process::id(),
            next_token()
        ));
        let cwd = home.join("project");
        std::fs::create_dir_all(&cwd)?;
        let first = Scope {
            id: "selected",
            workspace: &home,
            cwd: &cwd,
        };
        let second = Scope {
            id: "other",
            workspace: &home,
            cwd: &home,
        };
        let services =
            Services::open(runtime.clone(), &exe, &home, &["terminalController"]).await?;
        let result = tokio::time::timeout(Duration::from_secs(30), async {
            let env = services.call(&first, terminal("environment", Agent), vec![]).await?;
            assert_eq!(env["value"]["cwd"], json!(cwd), "{env}");
            let shells = services.call(&first, terminal("shells", Agent), vec![]).await?;
            let shell = shells["value"].as_array().unwrap_or_else(|| panic!("{shells}")).iter()
                .find(|s| s["path"].as_str().unwrap().to_lowercase().ends_with("cmd.exe")).unwrap();
            let id = json!("dshr-io-test");
            let request = json!({"id":id,"cols":80,"rows":24,"shellPath":shell["path"]});
            let created = services.call(&first, terminal("create", Agent), vec![request]).await?;
            assert_eq!(created["value"]["origin"], "user", "{created}");
            assert_eq!(services.call(&second, terminal("list", Id), vec![]).await?["value"], json!([]));
            assert_eq!(services.call(&second, terminal("rename", Agent), vec![id.clone(), json!("unrelated")]).await?["ok"], false);
            let mut connection = services.connect(&first, terminal("attach", Agent), vec![id.clone()])?;
            assert_eq!(connection.stream.next().await?.unwrap()["type"], "snapshot");
            connection.send(json!({"type":"write","sequence":1,"data":"echo dshr-io-%DSH_SESSION_ID%\r","typed":true})).await?;
            let mut output = String::new();
            let mut ack = false;
            while !ack || !output.contains("dshr-io-selected") {
                let item = connection.stream.next().await?.unwrap();
                if item["type"] == "ack" { assert_eq!(item["sequence"], 1); ack = true; }
                if item["type"] == "output" { output.push_str(item["data"].as_str().unwrap()); }
            }
            connection.send(json!({"type":"resize","sequence":2,"cols":92,"rows":27})).await?;
            while connection.stream.next().await?.unwrap()["sequence"] != 2 {}
            let list = services.call(&first, terminal("list", Id), vec![]).await?;
            assert_eq!(list["value"][0]["cols"], 92, "{list}");
            let closed = services.call(&first, terminal("close", Agent), vec![id]).await?;
            assert_eq!(closed["ok"], true, "{closed}");
            while connection.stream.next().await?.is_some() {}
            Ok::<_,io::Error>(())
        }).await?;
        services.close().await?;
        std::fs::remove_dir_all(home)?;
        result
    }
}

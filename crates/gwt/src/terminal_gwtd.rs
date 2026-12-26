//! The gwtd of the whole terminal (Issue #9051): one process per user for what
//! belongs to no single project. A project's own work stays with the gwtd of
//! that project.
//!
//! It does nothing by itself. A client asks and gets one answer, over the same
//! local transport as the project gwtds, and the process ends when its last
//! client leaves (SPEC core/terminal-gwtd).

use std::{
    fs::{File, OpenOptions},
    io,
    path::{Path, PathBuf},
    process::{Child, Stdio},
    time::{Duration, Instant},
};

use fs2::FileExt;
use gwt_core::{timestamp::UtcTimestamp, usage::UsageSnapshot};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::{
    agent_capability::constant_time_token_eq,
    cli::daemon::transport::{
        check_server_identity, cleanup_stale_bind, prepare_bind_parent, IpcListener, IpcReadHalf,
        IpcStream, IpcWriteHalf,
    },
    project_lanes::{ProjectLanes, ProjectSight},
    usage_collection::Poller,
};

/// Hidden role of the `gwtd` binary.
pub const TERMINAL_GWTD_ARG: &str = "__gwt-terminal";

const PROTOCOL: u32 = 1;
/// How long a started process waits for the client that wanted it.
const FIRST_CLIENT_TIMEOUT: Duration = Duration::from_secs(30);
const HELLO_TIMEOUT: Duration = Duration::from_secs(5);
/// Also the time a predecessor gets to leave.
const START_TIMEOUT: Duration = Duration::from_secs(10);
/// A collection reads every conversation of a long-used machine.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Endpoint {
    pid: u32,
    bind: String,
    token: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct Hello {
    protocol: u32,
    version: String,
    token: String,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "welcome", rename_all = "snake_case")]
enum Welcome {
    Accepted,
    /// This process belongs to another version and leaves.
    Leaving,
    Refused {
        reason: String,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "ask", rename_all = "snake_case")]
enum Request {
    /// Read the usage now. `force` skips the pause between two network reads,
    /// so it stands for a person who asked.
    Usage {
        force: bool,
        project_roots: Vec<PathBuf>,
    },
    /// Read these projects, each in its own lane. They are all that the client
    /// has open.
    Projects { project_roots: Vec<PathBuf> },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "answer", rename_all = "snake_case")]
enum Answer {
    Usage { snapshot: UsageSnapshot },
    Projects { projects: Vec<ProjectSight> },
    Failed { reason: String },
}

impl Answer {
    /// Why this is not the answer that was asked for.
    fn into_reason(self) -> String {
        match self {
            Self::Failed { reason } => reason,
            _ => "the terminal gwtd answered something else".into(),
        }
    }
}

/// What the process holds for its clients.
#[derive(Default)]
struct Work {
    usage: tokio::sync::Mutex<Poller>,
    lanes: ProjectLanes,
}

fn directory() -> PathBuf {
    gwt_core::paths::gwt_home().join("machine-state/terminal-gwtd")
}

fn endpoint_path(dir: &Path) -> PathBuf {
    dir.join("endpoint.json")
}

async fn write_line(writer: &mut IpcWriteHalf, value: &impl Serialize) -> io::Result<()> {
    let mut line = serde_json::to_vec(value).map_err(io::Error::other)?;
    line.push(b'\n');
    writer.write_all(&line).await?;
    writer.flush().await
}

async fn read_line<T: DeserializeOwned>(reader: &mut BufReader<IpcReadHalf>) -> io::Result<T> {
    let mut line = Vec::new();
    if reader.read_until(b'\n', &mut line).await? == 0 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    serde_json::from_slice(&line).map_err(io::Error::other)
}

/// Run the [`TERMINAL_GWTD_ARG`] role until its last client leaves.
pub fn run() -> Result<(), String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    let result = runtime.block_on(async {
        match Server::start(&directory(), env!("CARGO_PKG_VERSION")).await {
            Ok(Some(server)) => {
                let _logs = gwt_core::logging::init(gwt_core::logging::LoggingConfig::new(
                    gwt_core::paths::gwt_logs_dir(),
                ))
                .map(|mut handles| {
                    // No window reads this process's log.
                    drop(handles.take_ui_rx());
                    handles
                });
                server.serve(FIRST_CLIENT_TIMEOUT).await;
                Ok(())
            }
            // Another process serves this terminal already.
            Ok(None) => Ok(()),
            Err(error) => Err(error.to_string()),
        }
    });
    // Nobody waits for a collection that is still running.
    runtime.shutdown_background();
    result
}

struct Server {
    dir: PathBuf,
    listener: IpcListener,
    socket: PathBuf,
    token: String,
    version: String,
    /// Held for the life of the process: it is what makes it the only one.
    _lock: File,
}

impl Server {
    async fn start(dir: &Path, version: &str) -> io::Result<Option<Self>> {
        std::fs::create_dir_all(dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("owner.lock"))?;
        let deadline = Instant::now() + START_TIMEOUT;
        while let Err(error) = FileExt::try_lock_exclusive(&lock) {
            if error.raw_os_error() != fs2::lock_contended_error().raw_os_error() {
                return Err(error);
            }
            // A predecessor that leaves takes its endpoint away first.
            if endpoint_path(dir).exists() || Instant::now() >= deadline {
                return Ok(None);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let endpoint = endpoint_path(dir);
        let socket = gwt_core::daemon::resolve_daemon_socket_path(&endpoint)
            .map_err(io::Error::other)?
            .path;
        prepare_bind_parent(&socket)?;
        cleanup_stale_bind(&socket);
        let listener = IpcListener::bind(&socket)?;
        let token = uuid::Uuid::new_v4().simple().to_string();
        let record = serde_json::to_vec(&Endpoint {
            pid: std::process::id(),
            bind: socket.to_string_lossy().into_owned(),
            token: token.clone(),
        })?;
        gwt_core::atomic_file::write_atomic(&endpoint, &record)?;
        Ok(Some(Self {
            dir: dir.to_path_buf(),
            listener,
            socket,
            token,
            version: version.to_string(),
            _lock: lock,
        }))
    }

    async fn serve(mut self, first_client: Duration) {
        let work = std::sync::Arc::new(Work::default());
        let mut next_client = 0;
        let mut clients = tokio::task::JoinSet::new();
        let mut served = false;
        while !(served && clients.is_empty()) {
            let stream = tokio::select! {
                stream = self.listener.accept() => stream,
                Some(_) = clients.join_next() => continue,
                () = tokio::time::sleep(first_client), if clients.is_empty() => break,
            };
            let stream = match stream {
                Ok(stream) => stream,
                Err(error) => {
                    tracing::warn!(%error, "terminal gwtd could not accept a client");
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    continue;
                }
            };
            let (reader, mut writer) = stream.into_split();
            let mut reader = BufReader::new(reader);
            let hello = tokio::time::timeout(HELLO_TIMEOUT, read_line::<Hello>(&mut reader)).await;
            let Ok(Ok(hello)) = hello else { continue };
            let welcome = self.welcome(&hello, clients.is_empty());
            if welcome == Welcome::Leaving {
                // The successor may start as soon as it reads this.
                let _ = std::fs::remove_file(endpoint_path(&self.dir));
            }
            if write_line(&mut writer, &welcome).await.is_err() && welcome != Welcome::Leaving {
                continue;
            }
            match welcome {
                Welcome::Accepted => {
                    served = true;
                    clients.spawn(answer_client(next_client, reader, writer, work.clone()));
                    next_client += 1;
                }
                Welcome::Leaving => break,
                Welcome::Refused { .. } => {}
            }
        }
    }

    fn welcome(&self, hello: &Hello, alone: bool) -> Welcome {
        let refused = |reason: &str| Welcome::Refused {
            reason: reason.to_string(),
        };
        if !constant_time_token_eq(&hello.token, &self.token) {
            return refused("the token does not match");
        }
        if hello.protocol == PROTOCOL && hello.version == self.version {
            return Welcome::Accepted;
        }
        if alone {
            Welcome::Leaving
        } else {
            refused("another version of gwt is using the terminal gwtd")
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        // The lock is still held, so both files are this process's own.
        let _ = std::fs::remove_file(endpoint_path(&self.dir));
        cleanup_stale_bind(&self.socket);
    }
}

async fn answer_client(
    client: u64,
    reader: BufReader<IpcReadHalf>,
    writer: IpcWriteHalf,
    work: std::sync::Arc<Work>,
) {
    answer_requests(client, reader, writer, &work).await;
    work.lanes.forget(client);
}

async fn answer_requests(
    client: u64,
    mut reader: BufReader<IpcReadHalf>,
    mut writer: IpcWriteHalf,
    work: &Work,
) {
    while let Ok(request) = read_line::<Request>(&mut reader).await {
        let answer = tokio::select! {
            answer = answer(client, request, work) => answer,
            // The client left, or broke the turn-taking. Its answer is void.
            _ = reader.fill_buf() => return,
        };
        if write_line(&mut writer, &answer).await.is_err() {
            return;
        }
    }
}

async fn answer(client: u64, request: Request, work: &Work) -> Answer {
    match request {
        Request::Usage {
            force,
            project_roots,
        } => {
            let mut poller = work.usage.lock().await;
            let collected = std::mem::take(&mut *poller)
                .poll_in_background(UtcTimestamp::now(), force, project_roots.clone())
                .await;
            match collected {
                Ok((returned, mut snapshot)) => {
                    *poller = returned;
                    keep_visible_sessions(&mut snapshot, &project_roots);
                    Answer::Usage { snapshot }
                }
                Err(error) => Answer::Failed {
                    reason: error.to_string(),
                },
            }
        }
        Request::Projects { project_roots } => match work.lanes.look(client, project_roots).await {
            Ok(projects) => Answer::Projects { projects },
            Err(error) => Answer::Failed {
                reason: error.to_string(),
            },
        },
    }
}

/// A long-used machine has thousands of past sessions, and a window shows only
/// those of its own project (#8121). The rest need not cross the connection.
fn keep_visible_sessions(snapshot: &mut UsageSnapshot, project_roots: &[PathBuf]) {
    let roots: Vec<_> = project_roots
        .iter()
        .filter_map(|root| dunce::canonicalize(root).ok())
        .collect();
    snapshot.sessions.retain(|session| {
        session.active
            || session
                .project_path
                .as_ref()
                .is_some_and(|path| roots.contains(path))
    });
}

type Connection = (BufReader<IpcReadHalf>, IpcWriteHalf);

/// Why a connection did not come about.
#[derive(Debug)]
enum ConnectError {
    /// Nobody serves the terminal, so a process may be started.
    Absent(String),
    Failed(String),
}

/// Asks the terminal's gwtd, and starts it when it is not running.
pub struct Client {
    program: PathBuf,
    dir: PathBuf,
    connection: Option<Connection>,
    child: Option<Child>,
}

impl Client {
    /// `program` is the `gwtd` of this gwt.
    pub fn new(program: PathBuf) -> Self {
        Self {
            program,
            dir: directory(),
            connection: None,
            child: None,
        }
    }

    pub fn of_this_gwt() -> io::Result<Self> {
        let current = std::env::current_exe()?;
        Ok(Self::new(crate::cli::gwtd_resolver::gwtd_companion_path(
            &current,
        )))
    }

    pub async fn usage(
        &mut self,
        force: bool,
        project_roots: Vec<PathBuf>,
    ) -> Result<UsageSnapshot, String> {
        let request = Request::Usage {
            force,
            project_roots,
        };
        match self.ask(&request).await? {
            Answer::Usage { snapshot } => Ok(snapshot),
            answer => Err(answer.into_reason()),
        }
    }

    /// What the lane of each project reads now. A project without an answer is
    /// named as such, and the others answer all the same.
    pub async fn projects(
        &mut self,
        project_roots: Vec<PathBuf>,
    ) -> Result<Vec<ProjectSight>, String> {
        match self.ask(&Request::Projects { project_roots }).await? {
            Answer::Projects { projects } => Ok(projects),
            answer => Err(answer.into_reason()),
        }
    }

    async fn ask(&mut self, request: &Request) -> Result<Answer, String> {
        let (mut reader, mut writer) = match self.connection.take() {
            Some(connection) => connection,
            None => self.connect().await?,
        };
        let answer = tokio::time::timeout(ANSWER_TIMEOUT, async {
            write_line(&mut writer, request).await?;
            read_line(&mut reader).await
        })
        .await
        .map_err(|_| "the terminal gwtd did not answer".to_string())?
        .map_err(|error| format!("ask the terminal gwtd: {error}"))?;
        // A connection with a missing answer is out of step and is not kept.
        self.connection = Some((reader, writer));
        Ok(answer)
    }

    async fn connect(&mut self) -> Result<Connection, String> {
        let deadline = Instant::now() + START_TIMEOUT;
        loop {
            let error = match self.attach().await {
                Ok(connection) => return Ok(connection),
                Err(ConnectError::Failed(error)) => return Err(error),
                Err(ConnectError::Absent(error)) => error,
            };
            if Instant::now() >= deadline {
                return Err(error);
            }
            let running = self
                .child
                .as_mut()
                .is_some_and(|child| matches!(child.try_wait(), Ok(None)));
            if !running {
                self.child = Some(self.start()?);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    fn start(&self) -> Result<Child, String> {
        let mut command = gwt_core::process::hidden_command(&self.program);
        command
            .arg(TERMINAL_GWTD_ARG)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // It must serve the home that this client looks in.
        if let Some(home) = gwt_core::env::var_os("HOME") {
            command.env("HOME", home);
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        command
            .spawn()
            .map_err(|error| format!("start {}: {error}", self.program.display()))
    }

    async fn attach(&self) -> Result<Connection, ConnectError> {
        let record = match std::fs::read(endpoint_path(&self.dir)) {
            Ok(record) => record,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(ConnectError::Absent(
                    "the terminal gwtd is not running".into(),
                ))
            }
            Err(error) => return Err(ConnectError::Failed(error.to_string())),
        };
        let endpoint: Endpoint = serde_json::from_slice(&record)
            .map_err(|error| ConnectError::Absent(format!("terminal gwtd record: {error}")))?;
        let stream = IpcStream::connect(&endpoint.bind)
            .await
            .map_err(|error| ConnectError::Absent(format!("reach the terminal gwtd: {error}")))?;
        check_server_identity(&stream, endpoint.pid).map_err(ConnectError::Failed)?;
        let (reader, mut writer) = stream.into_split();
        let mut reader = BufReader::new(reader);
        let hello = Hello {
            protocol: PROTOCOL,
            version: env!("CARGO_PKG_VERSION").into(),
            token: endpoint.token,
        };
        let welcome = tokio::time::timeout(HELLO_TIMEOUT, async {
            write_line(&mut writer, &hello).await?;
            read_line(&mut reader).await
        })
        .await;
        match welcome {
            Ok(Ok(Welcome::Accepted)) => Ok((reader, writer)),
            Ok(Ok(Welcome::Refused { reason })) => Err(ConnectError::Failed(reason)),
            Ok(Ok(Welcome::Leaving)) => {
                Err(ConnectError::Absent("the previous version leaves".into()))
            }
            // It ended between its record and its answer.
            Ok(Err(error)) => Err(ConnectError::Absent(error.to_string())),
            Err(_) => Err(ConnectError::Failed(
                "the terminal gwtd did not greet".into(),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{project_lanes::Sight, project_task_list::TaskList};

    struct Terminal {
        temp: tempfile::TempDir,
        _home: gwt_core::test_support::ScopedGwtHome,
        _codex: gwt_core::test_support::ScopedEnvOverride,
        _claude: gwt_core::test_support::ScopedEnvOverride,
    }

    impl Terminal {
        fn new() -> Self {
            let temp = gwt_core::test_support::socket_tempdir().unwrap();
            let at = |name: &str| temp.path().join(name);
            Self {
                _home: gwt_core::test_support::ScopedGwtHome::set(temp.path()),
                _codex: gwt_core::test_support::ScopedEnvOverride::set("CODEX_HOME", at("codex")),
                _claude: gwt_core::test_support::ScopedEnvOverride::set(
                    "CLAUDE_CONFIG_DIR",
                    at("claude"),
                ),
                temp,
            }
        }

        async fn server(&self, version: &str) -> Option<Server> {
            Server::start(&directory(), version).await.unwrap()
        }

        /// A client whose `gwtd` cannot be started.
        fn client(&self) -> Client {
            Client::new(self.temp.path().join("no-gwtd"))
        }
    }

    const THIS: &str = env!("CARGO_PKG_VERSION");

    #[tokio::test]
    async fn one_process_answers_and_ends_with_its_last_client() {
        let terminal = Terminal::new();
        let server = terminal.server(THIS).await.expect("the first one serves");
        assert!(terminal.server(THIS).await.is_none(), "there is only one");
        let mut serving = tokio::spawn(server.serve(FIRST_CLIENT_TIMEOUT));
        let (mut one, mut two) = (terminal.client(), terminal.client());
        for _ in 0..2 {
            let snapshot = one.usage(false, Vec::new()).await.unwrap();
            assert!(!snapshot.accounts.is_empty());
        }
        two.usage(false, Vec::new()).await.unwrap();
        drop(one);
        two.usage(false, Vec::new()).await.unwrap();
        assert!(!serving.is_finished(), "another client is still there");
        drop(two);
        (&mut serving).await.unwrap();
        assert!(!endpoint_path(&directory()).exists());
        // The next one may serve at once.
        assert!(terminal.server(THIS).await.is_some());
    }

    #[tokio::test]
    async fn a_process_without_a_client_ends() {
        let terminal = Terminal::new();
        let server = terminal.server(THIS).await.unwrap();
        // test-hygiene: allow-short-duration The end of the wait is what is tested.
        server.serve(Duration::from_millis(1)).await;
        assert!(!endpoint_path(&directory()).exists());
    }

    #[tokio::test]
    async fn another_version_leaves_unless_it_is_in_use() {
        let terminal = Terminal::new();
        let server = terminal.server("0.0.1").await.unwrap();
        let hello = |version: &str, token: &str| Hello {
            protocol: PROTOCOL,
            version: version.into(),
            token: token.into(),
        };
        let token = server.token.clone();
        assert_eq!(
            server.welcome(&hello("0.0.1", &token), true),
            Welcome::Accepted
        );
        assert!(matches!(
            server.welcome(&hello(THIS, &token), false),
            Welcome::Refused { .. }
        ));
        assert!(matches!(
            server.welcome(&hello("0.0.1", "guess"), true),
            Welcome::Refused { .. }
        ));
        let serving = tokio::spawn(server.serve(FIRST_CLIENT_TIMEOUT));
        assert!(matches!(
            terminal.client().attach().await,
            Err(ConnectError::Absent(_))
        ));
        serving.await.unwrap();
        assert!(terminal.server(THIS).await.is_some());
    }

    /// Saves a queue for a new project and returns its folder.
    fn project_with_queue(terminal: &Terminal, name: &str, waiting: &[u64]) -> PathBuf {
        let root = terminal.temp.path().join(name);
        std::fs::create_dir(&root).unwrap();
        let mut state = crate::SchedulerState::with_prefs(
            Default::default(),
            crate::SchedulerPrefs {
                enabled: true,
                ..Default::default()
            },
        );
        state.terminal_queue_push(waiting, "owner", "2026-12-26T00:00:00Z");
        let path = crate::scheduler_prefs_path_for_repo_path(&root);
        crate::save_scheduler_prefs(&path, &state.prefs()).unwrap();
        root
    }

    fn read(project_root: &Path, waiting: &[u64]) -> ProjectSight {
        ProjectSight {
            project_root: project_root.into(),
            sight: Sight::Read(TaskList {
                enabled: true,
                waiting: waiting.into(),
                ..Default::default()
            }),
        }
    }

    /// AC-009, AC-011: nothing of a lane exists until a project is asked for,
    /// and a client sees each of its projects as saved.
    #[tokio::test]
    async fn each_project_is_read_in_its_own_lane_and_only_when_asked() {
        let terminal = Terminal::new();
        let work = Work::default();
        let ask = |client, request| answer(client, request, &work);
        ask(
            0,
            Request::Usage {
                force: false,
                project_roots: Vec::new(),
            },
        )
        .await;
        let nothing = Request::Projects {
            project_roots: Vec::new(),
        };
        assert!(
            matches!(ask(0, nothing).await, Answer::Projects { projects } if projects.is_empty())
        );
        assert!(!work.lanes.is_running());

        let one = project_with_queue(&terminal, "one", &[7, 3]);
        let two = project_with_queue(&terminal, "two", &[]);
        let sights = |projects: Vec<PathBuf>, client| work.lanes.look(client, projects);
        assert_eq!(
            sights(vec![two.clone(), one.clone()], 0).await.unwrap(),
            [read(&one, &[7, 3]), read(&two, &[])]
        );
        // Another window keeps a project that this one closes.
        assert_eq!(
            sights(vec![two.clone()], 1).await.unwrap(),
            [read(&two, &[])]
        );
        work.lanes.forget(0);
        assert_eq!(work.lanes.names(), [two]);
        work.lanes.forget(1);
        assert!(work.lanes.names().is_empty());
    }

    /// AC-010: one project whose file does not answer holds up neither the
    /// other projects nor the usage.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_project_that_does_not_answer_holds_up_nothing_else() {
        let terminal = Terminal::new();
        let stuck = project_with_queue(&terminal, "stuck", &[1]);
        let other = project_with_queue(&terminal, "other", &[2]);
        let saved = crate::scheduler_prefs_path_for_repo_path(&stuck);
        let content = std::fs::read(&saved).unwrap();
        std::fs::remove_file(&saved).unwrap();
        gwt_core::test_support::make_fifo(&saved);

        let server = terminal.server(THIS).await.unwrap();
        let serving = tokio::spawn(server.serve(FIRST_CLIENT_TIMEOUT));
        let (mut lanes, mut usage) = (terminal.client(), terminal.client());
        let roots = vec![stuck.clone(), other.clone()];
        let no_answer = ProjectSight {
            project_root: stuck.clone(),
            sight: Sight::NoAnswer,
        };
        assert_eq!(
            lanes.projects(roots.clone()).await.unwrap(),
            [read(&other, &[2]), no_answer]
        );
        usage.usage(false, Vec::new()).await.unwrap();

        // The file answers after all: the lane goes on from where it was.
        std::fs::write(&saved, content).unwrap();
        std::fs::remove_file(&saved).unwrap();
        let sights = lanes.projects(roots).await.unwrap();
        assert_eq!(sights[0], read(&other, &[2]));
        assert!(matches!(sights[1].sight, Sight::Read(_)));
        drop((lanes, usage));
        serving.await.unwrap();
    }

    #[tokio::test]
    async fn a_gwtd_that_cannot_start_is_reported() {
        let terminal = Terminal::new();
        let error = terminal.client().usage(false, Vec::new()).await;
        assert!(error.unwrap_err().contains("no-gwtd"));
    }

    #[test]
    fn only_sessions_a_window_can_show_are_sent() {
        let temp = tempfile::tempdir().unwrap();
        let open = temp.path().join("open");
        let closed = temp.path().join("closed");
        for root in [&open, &closed] {
            std::fs::create_dir(root).unwrap();
        }
        let row = |id: &str, root: &Path, active: bool| {
            let mut usage = gwt_core::usage::codex::parse_codex_session(id, "");
            usage.session_id = id.into();
            usage.project_path = Some(dunce::canonicalize(root).unwrap());
            usage.active = active;
            usage
        };
        let mut snapshot = UsageSnapshot {
            sessions: vec![
                row("open-past", &open, false),
                row("closed-past", &closed, false),
                row("closed-live", &closed, true),
            ],
            ..Default::default()
        };
        keep_visible_sessions(&mut snapshot, &[open]);
        let kept: Vec<_> = snapshot
            .sessions
            .iter()
            .map(|row| &row.session_id)
            .collect();
        assert_eq!(kept, ["open-past", "closed-live"]);
    }
}

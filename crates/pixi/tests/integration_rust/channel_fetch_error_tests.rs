use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    process::Output,
    time::Duration,
};

use axum::{
    Router,
    http::{StatusCode, Uri, header},
    response::IntoResponse,
};
use pixi_test_utils::{LocalChannel, MockRepoData, Package, format_diagnostic};
use rattler_conda_types::Subdir;
use tempfile::TempDir;
use tokio::{net::TcpListener, process::Command};

use crate::common::PixiControl;
use crate::setup_tracing;

async fn locked_workspace(pixi: PixiControl) -> (PixiControl, LocalChannel) {
    let mut db = MockRepoData::default();
    db.add_package(Package::build("foo", "1").with_materialize(true).finish());
    let channel = db.into_channel().await.unwrap();

    pixi.init()
        .with_local_channel(channel.url().to_file_path().unwrap())
        .await
        .unwrap();
    append_to_manifest(&pixi, "foo = \"*\"\n");
    pixi.lock().await.unwrap();
    (pixi, channel)
}

fn append_to_manifest(pixi: &PixiControl, section: &str) {
    let mut manifest = fs_err::read_to_string(pixi.manifest_path()).unwrap();
    manifest.push_str(section);
    fs_err::write(pixi.manifest_path(), manifest).unwrap();
}

fn point_workspace_at(pixi: &PixiControl, channel: &LocalChannel, server: SocketAddr) {
    let channel_path = channel.url().to_file_path().unwrap();
    let channel_path = channel_path.to_str().unwrap();
    for path in [
        pixi.manifest_path(),
        pixi.workspace_path().join("pixi.lock"),
    ] {
        let contents = fs_err::read_to_string(&path).unwrap();
        let contents = contents
            .replace(&format!("file://{channel_path}"), channel_path)
            .replace(channel_path, &format!("http://{server}"));
        fs_err::write(path, contents).unwrap();
    }
}

async fn serve_not_found() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = Router::new().fallback(|| async { StatusCode::NOT_FOUND });
    tokio::spawn(async move { axum::serve(listener, router).await });
    addr
}

fn headline_and_help(rendered: &str) -> String {
    rendered
        .lines()
        .filter(|line| line.starts_with("  ×") || line.starts_with("  help:"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn unwrapped_headline_and_help(rendered: &str) -> String {
    let headline = rendered
        .lines()
        .find_map(|line| line.split_once("×").map(|(_, rest)| rest.trim()))
        .unwrap();
    let help = rendered
        .lines()
        .skip_while(|line| !line.trim_start().starts_with("help:"))
        .map(str::trim)
        .collect::<Vec<_>>()
        .join(" ");
    format!("× {headline}\n{help}")
}

#[tokio::test]
async fn install_explains_a_package_that_changed_on_the_channel() {
    setup_tracing();
    let (pixi, _channel) = locked_workspace(PixiControl::new().unwrap()).await;

    let lock_path = pixi.workspace_path().join("pixi.lock");
    let lock = fs_err::read_to_string(&lock_path).unwrap();
    let sha256 = lock
        .lines()
        .find_map(|line| line.trim().strip_prefix("sha256: "))
        .unwrap()
        .to_string();
    fs_err::write(&lock_path, lock.replace(&sha256, &"0".repeat(64))).unwrap();

    let error = pixi.install().with_locked().await.unwrap_err();

    insta::assert_snapshot!(headline_and_help(&format_diagnostic(error.as_ref())), @"
    × foo-1-0.conda on the channel is not the same file that pixi.lock expects
    help: the package was probably rebuilt and republished under the same name. Run `pixi update <package>` to record the new version, then commit pixi.lock
    ");
}

#[tokio::test]
#[cfg_attr(not(feature = "online_tests"), ignore)]
async fn install_explains_a_package_missing_from_the_channel() {
    setup_tracing();
    let (pixi, channel) = locked_workspace(PixiControl::new().unwrap().with_network_access()).await;
    let server = serve_not_found().await;
    point_workspace_at(&pixi, &channel, server);

    let error = pixi.install().with_locked().await.unwrap_err();

    insta::assert_snapshot!(headline_and_help(&format_diagnostic(error.as_ref())), @"
    × foo-1-0.conda is no longer available on the channel
    help: the package may have been removed or replaced by a newer build. Run `pixi update <package>` to choose a version that exists, then commit pixi.lock
    ");
}

fn foo_package(contents: &str) -> Package {
    Package::build("foo", "1")
        .with_subdir(Subdir::NoArch)
        .with_materialize(true)
        .with_file("share/foo.txt", contents, false)
        .finish()
}

async fn write_channel(dir: &Path, contents: &str) {
    MockRepoData::default()
        .with_package(foo_package(contents))
        .write_repodata(dir)
        .await
        .unwrap();
}

async fn serve_cacheable(root: PathBuf) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = Router::new().fallback(move |uri: Uri| {
        let root = root.clone();
        async move {
            let path = root.join(uri.path().trim_start_matches('/'));
            match tokio::fs::read(path).await {
                Ok(bytes) => ([(header::CACHE_CONTROL, "max-age=3600")], bytes).into_response(),
                Err(_) => StatusCode::NOT_FOUND.into_response(),
            }
        }
    });
    tokio::spawn(async move { axum::serve(listener, router).await });
    addr
}

const EXEC_TIMEOUT: Duration = Duration::from_secs(120);

struct ExecRunner {
    cache: TempDir,
    home: TempDir,
    channel: String,
}

impl ExecRunner {
    fn new(server: SocketAddr) -> Self {
        Self {
            cache: tempfile::tempdir().unwrap(),
            home: tempfile::tempdir().unwrap(),
            channel: format!("http://{server}"),
        }
    }

    async fn exec_true(&self) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_pixi"));
        command
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", self.home.path())
            .env("XDG_CONFIG_HOME", self.home.path().join("config"))
            .env("PIXI_HOME", self.home.path().join("pixi"))
            .env("PIXI_CACHE_DIR", self.cache.path())
            .env("NO_COLOR", "1")
            .args(["exec", "--channel", &self.channel, "--spec", "foo", "true"])
            .kill_on_drop(true);
        tokio::time::timeout(EXEC_TIMEOUT, command.output())
            .await
            .expect("pixi exec timed out")
            .unwrap()
    }

    fn forget_downloaded_packages_and_environments(&self) {
        for dir in [
            pixi_consts::consts::CONDA_PACKAGE_CACHE_DIR,
            pixi_consts::consts::CACHED_ENVS_DIR,
        ] {
            fs_err::remove_dir_all(self.cache.path().join(dir)).unwrap();
        }
    }
}

#[tokio::test]
#[cfg_attr(not(feature = "online_tests"), ignore)]
async fn exec_explains_a_package_republished_behind_a_cached_index() {
    setup_tracing();
    let channel = tempfile::tempdir().unwrap();
    write_channel(channel.path(), "original").await;
    let runner = ExecRunner::new(serve_cacheable(channel.path().to_path_buf()).await);
    assert!(runner.exec_true().await.status.success());

    write_channel(channel.path(), "republished").await;
    runner.forget_downloaded_packages_and_environments();
    let output = runner.exec_true().await;

    assert!(!output.status.success());
    insta::assert_snapshot!(unwrapped_headline_and_help(&String::from_utf8_lossy(&output.stderr)), @"
    × foo-1-0.conda on the channel does not match the channel's package index
    help: the package was probably republished while pixi had an older copy of the index. Run `pixi clean cache --repodata` and try again
    ");
}

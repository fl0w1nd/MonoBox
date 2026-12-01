//! Drives the installed helperd as the GUI would, for development. `apply` holds a GUI session,
//! without which helperd starts no core, and prints the status once the core settles; leaving
//! the session leaves the core running. `off` returns once helperd accepted it; `watch` follows
//! the outcome:
//!
//!     cargo run -p helper-api --example ctl -- status|watch|apply <profile.json> proxy|tun|both [<proxy port>]|off|watch-proxy [--helper-endpoint <path>]

use helper_api::proto::{self, ApplyRequest};
use tokio_stream::StreamExt;

fn print(status: &proto::Status) {
    let api = status.api.as_ref().map(|a| format!("127.0.0.1:{} secret={}", a.port, a.secret)).unwrap_or_default();
    println!(
        "{:?} desired_switches={:?} invocation_id={} pid={} core={} api={api} proxy_port={} error={:?}",
        status.state(),
        status.desired_switches.unwrap_or_default(),
        status.invocation_id,
        status.pid,
        status.core_version,
        status.overrides.as_ref().map_or(0, |o| o.proxy_port),
        status.last_error
    );
    if let Some(exit) = &status.last_exit {
        println!("  last exit: code={:?} signal={:?}\n{}", exit.code, exit.signal, exit.process_output_excerpt);
    }
}

fn print_proxy(state: &proto::SystemProxyState) {
    println!("settled={} applied={:?} error={:?}", state.settled, state.applied, state.error);
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let helper_endpoint = match args.iter().position(|a| a == "--helper-endpoint") {
        Some(i) => {
            let path = args.remove(i + 1);
            args.remove(i);
            path
        }
        None => helper_api::ENDPOINT.into(),
    };
    let mut client = helper_api::connect(helper_endpoint).await?;
    let empty = proto::Empty {};
    match args.first().map(String::as_str) {
        Some("status") => {
            let info = client.get_info(empty).await?.into_inner();
            println!("helperd {} pid {}", info.version, info.pid);
            let status = client.watch_status(proto::Empty {}).await?.into_inner().next().await.ok_or("no status")??;
            print(&status);
        }
        Some("watch") => {
            let mut statuses = client.watch_status(empty).await?.into_inner();
            while let Some(status) = statuses.next().await {
                print(&status?);
            }
        }
        Some("apply") => {
            let path = args.get(1).ok_or("apply needs a profile path")?;
            let profile = tokio::fs::read_to_string(path).await?;
            let (system_proxy, tun) = switches(args.get(2))?;
            let proxy_port = args.get(3).map(|p| p.parse()).transpose()?.unwrap_or(0);
            let overrides = proto::Overrides { proxy_port, ..Default::default() };
            let request = ApplyRequest {
                enable_system_proxy: Some(system_proxy),
                enable_tun_mode: Some(tun),
                config_json: Some(profile),
                overrides: Some(overrides),
                profile_id: path.clone(),
            };
            let _session = client.open_gui_session(proto::Empty {}).await?.into_inner();
            client.apply(request).await?;
            // Answered once helperd has taken the request and reconciled, or while it starts; only
            // the order matters, so an unreadable working directory does not stop here.
            let _ = client.get_working_directory(proto::Empty {}).await;
            let mut statuses = client.watch_status(proto::Empty {}).await?.into_inner();
            loop {
                let status = statuses.next().await.ok_or("helperd ended the status stream before the core settled")??;
                if matches!(status.state(), proto::CoreState::Running | proto::CoreState::Stopped | proto::CoreState::Failed) {
                    print(&status);
                    break;
                }
            }
        }
        Some("off") => {
            let request = ApplyRequest { enable_system_proxy: Some(false), enable_tun_mode: Some(false), ..Default::default() };
            client.apply(request).await?;
        }
        Some("watch-proxy") => {
            let mut states = client.watch_system_proxy(empty).await?.into_inner();
            while let Some(state) = states.next().await {
                print_proxy(&state?);
            }
        }
        _ => return Err("usage: ctl status|watch|apply <profile.json> proxy|tun|both [<proxy port>]|off|watch-proxy [--helper-endpoint <path>]".into()),
    }
    Ok(())
}

/// The system proxy and tun switches.
fn switches(arg: Option<&String>) -> Result<(bool, bool), Box<dyn std::error::Error>> {
    Ok(match arg.map(String::as_str) {
        Some("proxy") => (true, false),
        Some("tun") => (false, true),
        Some("both") => (true, true),
        _ => return Err("needs proxy, tun or both".into()),
    })
}

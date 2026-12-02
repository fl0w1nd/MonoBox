//! Helpers shared by the integration tests; each test uses some of them.
#![allow(dead_code)]

use std::net::TcpListener;
use std::time::Duration;

use helper_api::proto::{self, CoreState};
use tokio_stream::StreamExt;

pub type Client = helper_api::HelperClient<tonic::transport::Channel>;

/// The status once helperd took the requests sent so far and the core settled.
pub async fn settled(client: &mut Client) -> proto::Status {
    // Answered once the actor reconciled, or while it is starting.
    client.get_working_directory(proto::Empty {}).await.unwrap();
    let mut statuses = client.watch_status(proto::Empty {}).await.unwrap().into_inner();
    loop {
        let status = statuses.next().await.unwrap().unwrap();
        if matches!(status.state(), CoreState::Running | CoreState::Stopped | CoreState::Failed) {
            return status;
        }
    }
}

pub async fn eventually(what: &str, check: impl Fn() -> bool) {
    for _ in 0..100 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for {what}");
}

pub fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

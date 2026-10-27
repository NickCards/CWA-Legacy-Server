use std::{collections::HashMap, net::UdpSocket, sync::Arc, thread, time::Duration};
use parking_lot::RwLock;
use crate::{channel_manager::ChannelManager, game_server::GameServer, protocol::DisconnectReason};

fn should_revoke(result: Result<Option<u64>, ()>, guid: u32, failures: &mut u8) -> bool {
    match result {
        Ok(Some(found)) if found == u64::from(guid) => { *failures = 0; false }
        Ok(_) => true,
        Err(_) => { *failures = failures.saturating_add(1); *failures >= 2 }
    }
}

pub fn spawn(game: Arc<GameServer>, channels: Arc<RwLock<ChannelManager>>, socket: Arc<UdpSocket>) {
    thread::spawn(move || {
        let timer = crossbeam_channel::tick(Duration::from_secs(30));
        let mut failures = HashMap::<(u32, String), u8>::new();
        while timer.recv().is_ok() {
            let snapshot = game.session_validator().ticket_snapshot();
            failures.retain(|key, _| snapshot.contains(key));
            for chunk in snapshot.chunks(4) {
                let results = crate::DB_RUNTIME.block_on(async {
                    let mut tasks = tokio::task::JoinSet::new();
                    for (guid, ticket) in chunk.iter().cloned() {
                        let game = game.clone();
                        tasks.spawn(async move {
                            let result = match game.player_repositories() {
                                Some(repos) => tokio::time::timeout(Duration::from_secs(3),
                                    repos.session.lookup_player_by_ticket(&ticket)).await
                                    .map_err(|_| ()).and_then(|r| r.map_err(|_| ())),
                                None => Err(()),
                            };
                            (guid, ticket, result)
                        });
                    }
                    let mut results = Vec::new();
                    while let Some(result) = tasks.join_next().await {
                        if let Ok(result) = result { results.push(result); }
                    }
                    results
                });
                for (guid, ticket, result) in results {
                    if !should_revoke(result, guid, failures.entry((guid, ticket.clone())).or_default()) {
                        continue;
                    }
                    let manager = channels.write();
                    if !game.session_validator().matches_ticket(guid, &ticket) { continue; }
                    if let Some(channel) = manager.get_by_guid(guid) {
                        crate::disconnect_or_log_err(&mut channel.lock(), DisconnectReason::Application, &socket);
                    }
                    game.session_validator().unregister_client(guid);
                    crate::card_assault::bridge::logout(u64::from(guid));
                    crate::info!("Disconnected player {} after session verification failed", guid);
                }
            }
        }
    });
}

#[cfg(test)]
mod security_tests {
    use super::*;
    #[test]
    fn revoked_and_reassigned_sessions_fail_closed_and_transient_failure_is_bounded() {
        let mut failures = 0;
        assert!(should_revoke(Ok(None), 2, &mut failures));
        assert!(should_revoke(Ok(Some(3)), 2, &mut failures));
        assert!(!should_revoke(Err(()), 2, &mut failures));
        assert!(!should_revoke(Ok(Some(2)), 2, &mut failures));
        assert_eq!(failures, 0);
        assert!(!should_revoke(Err(()), 2, &mut failures));
        assert!(should_revoke(Err(()), 2, &mut failures));
    }
    #[test]
    fn stale_snapshot_does_not_match_replacement_session() {
        use crate::game_server::{middleware::SessionValidator, handlers::authentication::ClientInfo};
        let validator = SessionValidator::new(true);
        let info = |ticket: &str| ClientInfo {cas_session_id: "fixture-session".into(), ticket: ticket.into(),
            encryption_key: String::new(), live_gamer:false, country:String::new(), locale:0, loading_screen_id:0};
        validator.register_client(2, info("old"), 2).unwrap();
        let old = validator.ticket_snapshot();
        validator.register_client(2, info("new"), 2).unwrap();
        assert!(!validator.matches_ticket(old[0].0, &old[0].1));
        assert!(validator.matches_ticket(2, "new"));
    }
}

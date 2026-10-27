
use crate::{database::repositories::card_assault::RedeemCreditResult, game_server::{
    GameServer, Broadcast, ProcessPacketError,
    handlers::{character::{CharacterType, Player}, daily::error,
        lock_enforcer::CharacterLockRequest, minigame::MinigameType},
    packets::{GamePacket, tunnel::TunneledPacket, client_update::UpdateCredits},
}, persistence::PersistenceError};
use std::{collections::VecDeque, future::Future, sync::{LazyLock, Mutex}, time::Duration};
use tokio::sync::oneshot;
use super::bridge::Identity;

fn amount(archetype: i32) -> Option<u32> {
    match archetype {
        100024016 => Some(1500), 100024048 => Some(1000), 100024050 => Some(500),
        100024052 => Some(250), 100024054 => Some(100), _ => None,
    }
}
pub fn supported(archetype: i32) -> bool { amount(archetype).is_some() }

#[derive(Clone)]
pub struct PendingRedemption {
    instance: i32, archetype: i32, expected_credits: u32,
    uncertain: bool, applied: bool, complete: bool,
    receipt: Option<RedeemCreditResult>,
}
struct Pending {
    identity: Identity, instance: i32, archetype: i32,
    reply: oneshot::Sender<std::result::Result<RedeemCreditResult, String>>,
}
static QUEUE: LazyLock<Mutex<VecDeque<Pending>>> = LazyLock::new(|| Mutex::new(VecDeque::new()));
pub async fn redeem(identity: Identity, instance: i32, archetype: i32) -> std::result::Result<RedeemCreditResult, String> {
    let (send, receive) = oneshot::channel();
    {
        let mut queue = QUEUE.lock().unwrap();
        if queue.len() >= 128 { return Err("Redemption is busy. Please try again.".into()); }
        queue.push_back(Pending { identity, instance, archetype, reply: send });
    }
    receive.await.map_err(|_| "Redemption service stopped. Your owned loot is safe to retry.".to_string())?
}
fn bounded<T>(work: impl Future<Output = Result<T, PersistenceError>>) -> Result<T, PersistenceError> {
    crate::DB_RUNTIME.block_on(async {
        tokio::time::timeout(Duration::from_secs(10), work).await
            .map_err(|_| PersistenceError::api("Credit operation timed out"))?
    })
}

pub fn settle(sender: u32, player: &mut Player, game: &GameServer) -> Result<(), ProcessPacketError> {
    let Some(pending) = &mut player.pending_tcg_redemption else { return Ok(()); };
    if pending.complete { return Ok(()); }
    let repos = game.player_repositories().ok_or_else(|| error("Card Assault requires persistence"))?;
    let receipt = match bounded(repos.card_assault.redeem_credit(
        sender as u64, pending.instance, pending.archetype, pending.expected_credits,
    )) {
        Ok(receipt) => receipt,
        Err(e) => {

            let definite = !pending.uncertain && matches!(&e,
                PersistenceError::Http { status, .. } if (400..500).contains(status));
            pending.uncertain = true;
            if definite { player.pending_tcg_redemption = None; }
            return Err(error(format!("[TCG] Credit receipt is unresolved: {e}")));
        }
    };
    let award = amount(pending.archetype).ok_or_else(|| error("Invalid credit-card archetype"))?;
    if receipt.instance_number != pending.instance || receipt.awarded_credits != award {
        pending.uncertain = true;
        return Err(error("[TCG] Credit receipt identity or amount mismatch"));
    }
    if !pending.applied {
        let awarded_balance = pending.expected_credits.checked_add(award)
            .filter(|n| *n <= i32::MAX as u32).ok_or_else(|| error("Credit overflow"))?;

        let delta = if receipt.credits == awarded_balance { award }
            else if receipt.replayed && receipt.credits == pending.expected_credits { 0 }
            else { return Err(error("[TCG] Receipt wallet differs from its locked baseline")); };
        player.credits = player.credits.checked_add(delta)
            .filter(|n| *n <= i32::MAX as u32).ok_or_else(|| error("Credit overflow"))?;
        pending.applied = true;
    }
    if receipt.credits != player.credits {
        bounded(repos.player.update_credits(sender as u64, player.credits as i32))
            .map_err(|e| error(format!("[TCG] Wallet reconciliation is pending: {e}")))?;
    }
    pending.receipt = Some(RedeemCreditResult { credits: player.credits, ..receipt });
    pending.complete = true;
    Ok(())
}

pub(crate) fn redeem_locked(sender: u32, player: &mut Player, instance: i32, archetype: i32,
    game: &GameServer) -> Result<RedeemCreditResult, ProcessPacketError> {
    let award = amount(archetype).filter(|_| instance > 0)
        .ok_or_else(|| error("Invalid credit-card request"))?;
    settle(sender, player, game)?;
    if let Some(p) = &player.pending_tcg_redemption {
        if p.instance == instance && p.archetype == archetype {
            let receipt = p.receipt.clone().ok_or_else(|| error("Credit receipt missing"))?;
            return Ok(RedeemCreditResult { credits: player.credits, replayed: true, ..receipt });
        }
    }
    if crate::game_server::handlers::store::card_assault_purchase_pending(sender as u64) {
        return Err(error("Resolve the pending Card Assault purchase before claiming credits"));
    }
    crate::game_server::handlers::world_reward::settle(sender, player, game)?;
    player.credits.checked_add(award).filter(|n| *n <= i32::MAX as u32)
        .ok_or_else(|| error("Credit overflow"))?;
    let repos = game.player_repositories().ok_or_else(|| error("Card Assault requires persistence"))?;
    bounded(repos.player.update_credits(sender as u64, player.credits as i32))
        .map_err(|e| error(format!("[TCG] Cannot sync wallet before redemption: {e}")))?;
    player.pending_tcg_redemption = Some(PendingRedemption { instance, archetype,
        expected_credits: player.credits, uncertain: false, applied: false,
        complete: false, receipt: None });
    settle(sender, player, game)?;
    player.pending_tcg_redemption.as_ref().and_then(|p| p.receipt.clone())
        .ok_or_else(|| error("Credit receipt missing"))
}

pub fn process_pending(game: &GameServer) -> Vec<Broadcast> {
    let batch: Vec<_> = { let mut q = QUEUE.lock().unwrap(); let count = q.len().min(8); q.drain(..count).collect() };
    let mut broadcasts = Vec::new();
    for pending in batch {
        if pending.reply.is_closed() { continue; }
        let result = game.lock_enforcer().read_characters(|_| CharacterLockRequest {
            read_guids: vec![], write_guids: vec![pending.identity.player_guid],
            character_consumer: |_, _, mut characters, _| {
                if !super::bridge::valid_identity(&pending.identity) { return Err(error("World session expired")); }
                let character = characters.get_mut(&pending.identity.player_guid).ok_or_else(|| error("Player is no longer online"))?;
                let CharacterType::Player(player) = &mut character.stats.character_type else { return Err(error("Invalid player")); };
                let status = player.minigame_status.as_ref().ok_or_else(|| error("Card Assault is not active"))?;
                if status.group.stage_guid != pending.identity.stage_guid || !game.minigames()
                    .stage_config(status.group.stage_group_guid, status.group.stage_guid)
                    .is_some_and(|s| matches!(s.stage_config.minigame_type(), MinigameType::CardAssault)) {
                    return Err(error("Card Assault stage changed"));
                }
                redeem_locked(pending.identity.player_guid as u32, player, pending.instance, pending.archetype, game)
            },
        });
        if let Ok(result) = &result {
            super::collection_changed(pending.identity.player_guid);
            broadcasts.push(Broadcast::Single(pending.identity.player_guid as u32, vec![GamePacket::serialize(&TunneledPacket {
                unknown1: true, inner: UpdateCredits { new_credits: result.credits },
            })]));
        }
        let _ = pending.reply.send(result.map_err(|_| "Redemption could not be confirmed. Retry the same loot card.".to_string()));
    }
    broadcasts
}


use super::{character::{CharacterCategory, CharacterType, Player, RemovalMode},
    daily::error, distance3_pos, guid::{Guid, GuidTableIndexer},
    lock_enforcer::CharacterLockRequest, unique_guid::player_guid, zone::ZoneInstance};
use crate::game_server::{packets::{client_update::UpdateCredits, tunnel::TunneledPacket, GamePacket},
    Broadcast, GameServer, ProcessPacketError};

#[derive(Clone)]
pub struct PendingWorldReward {
    pub claim_id: uuid::Uuid,
    pub amount: u32,
    pub applied: bool,
    pub complete: bool,
}

pub fn settle(sender: u32, player: &mut Player, server: &GameServer) -> Result<(), ProcessPacketError> {
    crate::card_assault::redemption::settle(sender, player, server)?;
    let Some(pending) = &mut player.pending_world_reward else { return Ok(()); };
    if pending.complete { return Ok(()); }
    let repo = server.player_repositories().ok_or_else(|| error("Orb rewards require the API"))?;
    let receipt = crate::DB_RUNTIME.block_on(repo.player.claim_world_reward(sender as u64, pending.claim_id, pending.amount))
        .map_err(|e| error(format!("[ORB] Reward receipt pending for {sender}: {e}")))?;
    if receipt.awarded_credits != pending.amount as i32 { return Err(error("Orb receipt amount mismatch")); }
    if !pending.applied {
        player.credits = player.credits.checked_add(pending.amount)
            .filter(|n| *n <= i32::MAX as u32).ok_or_else(|| error("Orb credit overflow"))?;
        pending.applied = true;
    }
    if receipt.credits != player.credits as i32 {
        crate::DB_RUNTIME.block_on(repo.player.update_credits(sender as u64, player.credits as i32))
            .map_err(|e| error(format!("[ORB] Wallet reconciliation pending: {e}")))?;
    }
    pending.complete = true;
    Ok(())
}

fn notification(sender: u32, player: &mut Player) -> Vec<Broadcast> {
    if !player.pending_world_reward.as_ref().is_some_and(|p| p.complete) { return vec![]; }
    player.pending_world_reward = None;
    vec![Broadcast::Single(sender, vec![GamePacket::serialize(&TunneledPacket {
        unknown1: true, inner: UpdateCredits { new_credits: player.credits },
    })])]
}

pub fn try_collect(sender: u32, target: u64, server: &GameServer) -> Result<Option<Vec<Broadcast>>, ProcessPacketError> {
    server.lock_enforcer().read_characters(|_| CharacterLockRequest {
        read_guids: vec![], write_guids: vec![player_guid(sender), target],
        character_consumer: |table, _, mut characters, _| {
            let Some(mut orb) = characters.remove(&target) else { return Ok(None); };
            let CharacterType::AmbientNpc(npc) = &orb.stats.character_type else { return Ok(None); };
            let Some(amount) = npc.behavior.orb_credits else { return Ok(None); };
            if !orb.stats.is_spawned { return Ok(Some(vec![])); }
            let claim_id = npc.behavior.orb_claim_id;
            let Some(character) = characters.get_mut(&player_guid(sender)) else { return Ok(Some(vec![])); };
            if character.stats.instance_guid != orb.stats.instance_guid { return Ok(Some(vec![])); }
            if distance3_pos(character.stats.pos, orb.stats.pos) > orb.stats.interact_radius {
                return Ok(None);
            }
            let CharacterType::Player(player) = &mut character.stats.character_type else { return Ok(Some(vec![])); };
            settle(sender, player, server)?;
            let mut broadcasts = notification(sender, player);
            let repo = server.player_repositories().ok_or_else(|| error("Orb rewards require the API"))?;
            player.credits.checked_add(amount).filter(|n| *n <= i32::MAX as u32)
                .ok_or_else(|| error("Orb credit overflow"))?;

            crate::DB_RUNTIME.block_on(repo.player.update_credits(sender as u64, player.credits as i32))
                .map_err(|e| error(format!("[ORB] Cannot sync wallet before collection: {e}")))?;
            player.pending_world_reward = Some(PendingWorldReward { claim_id, amount, applied: false, complete: false });

            orb.stats.is_spawned = false;
            let recipients = ZoneInstance::all_players_nearby(super::character::Character::chunk(orb.stats.pos.x, orb.stats.pos.z), orb.stats.instance_guid, table);
            broadcasts.push(Broadcast::Multi(recipients, orb.stats.remove_packets(RemovalMode::Graceful {
                enable_death_animation: false, removal_delay_millis: 0, removal_effect_delay_millis: 0,
                removal_composite_effect_id: 0, fade_duration_millis: 1000,
            })));
            match settle(sender, player, server) {
                Ok(()) => broadcasts.extend(notification(sender, player)),
                Err(e) => crate::info!("{}", e),
            }
            Ok(Some(broadcasts))
        },
    })
}

pub fn retry_online(server: &GameServer) -> Vec<Broadcast> {
    server.lock_enforcer().read_characters(|table| {
        let players = table.keys().filter(|guid| matches!(table.index1(*guid), Some((CharacterCategory::PlayerReady, _, _)))).collect();
        CharacterLockRequest { read_guids: vec![], write_guids: players,
            character_consumer: |_, _, mut players, _| {
                let mut broadcasts = vec![];
                for character in players.values_mut() {
                    let sender = character.stats.guid() as u32;
                    let CharacterType::Player(player) = &mut character.stats.character_type else { continue; };
                    match settle(sender, player, server) {
                        Ok(()) => broadcasts.extend(notification(sender, player)),
                        Err(e) => crate::info!("{}", e),
                    }
                }
                broadcasts
            },
        }
    })
}

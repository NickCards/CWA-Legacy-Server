

use super::{inventory::attachments_from_item_guids, lock_enforcer::CharacterLockRequest};
use crate::{
    database::repositories::PlayerAppearanceData,
    game_server::{
        packets::{
            item::{Attachment, EquipmentSlot},
            player_update::{Customization, CustomizationSlot},
            portrait::{
                require_end, GeneratePortraitRequest, PortraitAppearance, PortraitDataRequest,
                PortraitDataResponse, PortraitKind,
            },
            GamePacket,
        },
        wrap_in_tunneled_client, Broadcast, CharacterType, GameServer, ProcessPacketError,
        ProcessPacketErrorType,
    },
};
use once_cell::sync::Lazy;
use packet_serialize::DeserializePacket;
use std::{collections::BTreeMap, io::Cursor};

static ENABLED: Lazy<bool> =
    Lazy::new(|| std::env::var("CWA_PLAYER_PORTRAITS_ENABLED").as_deref() == Ok("1"));

fn data_error(message: impl Into<String>) -> ProcessPacketError {
    ProcessPacketError::new(ProcessPacketErrorType::DatabaseError, message.into())
}

fn from_customizations(
    guid: u64,
    selected: &BTreeMap<CustomizationSlot, u32>,
    catalog: &BTreeMap<u32, Customization>,
    attachments: Vec<Attachment>,
) -> Result<PortraitAppearance, ProcessPacketError> {
    if selected.values().any(|id| !catalog.contains_key(id)) {
        return Err(data_error(
            "portrait customization is absent from the catalog",
        ));
    }
    let get = |slot| selected.get(&slot).and_then(|id| catalog.get(id));
    let string = |slot| {
        get(slot)
            .map(|c| c.customization_param1.clone())
            .unwrap_or_default()
    };
    let number = |slot| {
        get(slot)
            .map(|c| c.customization_param2)
            .unwrap_or_default()
    };
    Ok(PortraitAppearance {
        player_guid: guid,
        attachments,
        body_model: number(CustomizationSlot::BodyModel),
        head_model: string(CustomizationSlot::HeadModel),
        hair_model: string(CustomizationSlot::HairStyle),
        hair_color: number(CustomizationSlot::HairColor),
        eye_color: number(CustomizationSlot::EyeColor),
        skin_tone: string(CustomizationSlot::SkinTone),
        face_paint: string(CustomizationSlot::FacePattern),
        facial_hair: string(CustomizationSlot::FacialHair),
    })
}

fn from_persisted(
    row: PlayerAppearanceData,
    attachments: Vec<Attachment>,
) -> Result<PortraitAppearance, ProcessPacketError> {
    let number =
        |value: i32| u32::try_from(value).map_err(|_| data_error("negative appearance value"));
    Ok(PortraitAppearance {
        player_guid: row.player_guid,
        body_model: number(row.body_model)?,
        head_model: row.head_model,
        hair_model: row.hair_model,
        hair_color: number(row.hair_color)?,
        eye_color: number(row.eye_color)?,
        skin_tone: row.skin_tone,
        face_paint: row.face_paint,
        facial_hair: row.facial_hair,
        attachments,
    })
}

fn attachments(
    game: &GameServer,
    equipped: &BTreeMap<EquipmentSlot, u32>,
) -> Result<Vec<Attachment>, ProcessPacketError> {
    if equipped.values().any(|id| !game.items().contains_key(id)) {
        return Err(data_error(
            "portrait equipment is absent from the item catalog",
        ));
    }
    Ok(attachments_from_item_guids(equipped, game.items()))
}

fn snapshot(
    game: &GameServer,
    guid: u64,
) -> Result<Option<PortraitAppearance>, ProcessPacketError> {

    let online = game
        .lock_enforcer()
        .read_characters(|_| CharacterLockRequest {
            read_guids: vec![guid],
            write_guids: vec![],
            character_consumer: |_, characters, _, _| {
                let character = characters.get(&guid)?;
                let CharacterType::Player(player) = &character.stats.character_type else {
                    return None;
                };
                let equipped = player
                    .battle_classes
                    .get(&player.active_battle_class)
                    .map(|class| {
                        class
                            .items
                            .iter()
                            .map(|(slot, item)| (*slot, item.guid))
                            .collect()
                    })
                    .unwrap_or_default();
                Some(attachments(game, &equipped).and_then(|items| {
                    from_customizations(guid, &player.customizations, game.customizations(), items)
                }))
            },
        });
    if let Some(result) = online {
        return result.map(Some);
    }
    let Some(repos) = game.player_repositories() else {
        return Err(data_error("portrait requires player repositories"));
    };

    if tokio::runtime::Handle::try_current().is_ok() {
        return Err(data_error(
            "offline portrait lookup called inside an async runtime",
        ));
    }
    crate::DB_RUNTIME.block_on(async {
        let Some(player) = repos
            .player
            .get_by_guid(guid)
            .await
            .map_err(|e| data_error(format!("portrait player lookup: {e}")))?
        else {
            return Ok(None);
        };
        let row = repos
            .appearance
            .get_by_player_guid(guid)
            .await
            .map_err(|e| data_error(format!("portrait appearance lookup: {e}")))?
            .ok_or_else(|| data_error("portrait appearance row missing"))?;
        let items = repos
            .battle_class_items
            .get_by_player_and_class(guid, player.active_battle_class)
            .await
            .map_err(|e| data_error(format!("portrait loadout lookup: {e}")))?;
        let mut equipped = BTreeMap::new();
        for item in items {
            let slot = EquipmentSlot::from_database_id(item.equipment_slot)
                .ok_or_else(|| data_error("invalid portrait equipment slot"))?;
            if equipped.insert(slot, item.item_guid).is_some() {
                return Err(data_error("duplicate portrait equipment slot"));
            }
        }
        from_persisted(row, attachments(game, &equipped)?).map(Some)
    })
}

pub fn process_portrait_packet(
    game: &GameServer,
    cursor: &mut Cursor<&[u8]>,
    sender: u32,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    match u16::deserialize(cursor)? {
        1 => {
            let request = GeneratePortraitRequest::deserialize(cursor)?;
            require_end(cursor)?;

            crate::info!("[PORTRAIT] generation requested by {} flag={} p1={} p2={}; parameter semantics unresolved; images are generated on Headshot data requests",
                sender, request.flag, request.parameter1, request.parameter2);
            Ok(vec![])
        }
        3 => {
            let request = PortraitDataRequest::deserialize(cursor)?;
            if !*ENABLED {
                crate::debug!(
                    "[PORTRAIT] response disabled; target={} kind={}",
                    request.player_guid,
                    request.kind.as_str()
                );
                return Ok(vec![]);
            }

            if request.player_guid == 0 || request.player_guid > u32::MAX as u64 {
                return Ok(vec![]);
            }
            let appearance = match snapshot(game, request.player_guid) {
                Ok(Some(appearance)) => appearance,
                Ok(None) => {
                    crate::info!("[PORTRAIT] target {} not found", request.player_guid);
                    return Ok(vec![]);
                }
                Err(error) => {
                    crate::info!(
                        "[PORTRAIT] target {} unavailable: {}",
                        request.player_guid,
                        error
                    );
                    return Ok(vec![]);
                }
            };
            if let Err(reason) = appearance.validate() {
                crate::info!(
                    "[PORTRAIT] target {} rejected: {}",
                    request.player_guid,
                    reason
                );
                return Ok(vec![]);
            }
            let model = appearance.body_model;
            let equipment_count = appearance.attachments.len();
            let image = if request.kind == PortraitKind::Headshot {
                super::headshot::image(&appearance)
            } else {
                vec![]
            };
            let image_bytes = image.len();
            let response = PortraitDataResponse {
                kind: request.kind,
                appearance,
                image,
            };
            let bytes = GamePacket::serialize(&response);
            crate::info!("[PORTRAIT] response target={} requester={} kind={} model={} attachments={} bytes={} image_bytes={}",
                request.player_guid, sender, request.kind.as_str(), model, equipment_count, bytes.len(), image_bytes);
            Ok(vec![Broadcast::Single(
                sender,
                vec![wrap_in_tunneled_client(&bytes)],
            )])
        }
        other => {
            crate::debug!("[PORTRAIT] unsupported subtype {}", other);
            Ok(vec![])
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn portrait_snapshot_uses_resolved_customizations_and_preserves_colors() {
        let mut catalog = BTreeMap::new();
        let mut selected = BTreeMap::new();
        for (slot, id, name, value) in [
            (CustomizationSlot::BodyModel, 18, "", 484),
            (CustomizationSlot::HeadModel, 11, "CloneHead", 0),
            (CustomizationSlot::HairColor, 14, "", 48),
            (CustomizationSlot::EyeColor, 15, "", 3),
        ] {
            catalog.insert(
                id,
                Customization {
                    guid: id,
                    customization_slot: slot,
                    customization_param1: name.into(),
                    customization_param2: value,
                    comment: serde::de::IgnoredAny,
                },
            );
            selected.insert(slot, id);
        }
        let result = from_customizations(2, &selected, &catalog, vec![]).unwrap();
        assert_eq!(
            (result.body_model, result.hair_color, result.eye_color),
            (484, 48, 3)
        );
        assert_eq!(result.head_model, "CloneHead");
        assert!(result.validate().is_ok());
        catalog.remove(&11);
        assert!(from_customizations(2, &selected, &catalog, vec![]).is_err());
    }
}

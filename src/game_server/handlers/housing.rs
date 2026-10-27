use std::collections::{HashMap, VecDeque};
use std::io::{Cursor, Read};
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{LazyLock, Mutex};

use crate::database::repositories::PlayerHouseFixturesRepository;

use byteorder::{LittleEndian, ReadBytesExt};
use packet_serialize::DeserializePacket;

use crate::{
    debug,
    game_server::{
        packets::{
            client_update::{AddItems, AddItemsData},
            housing::{
                BuildArea, ChangeHouseNameRequest, EnterRequest, FixtureAsset, FixtureAssetData,
                FixtureUpdate, HouseDescription, HouseInfo, HouseInstanceData, HouseInstanceList,
                HouseItemList, HouseZoneData, HousingOpCode, InnerInstanceData,
                InstancePlacedFixture, NotifyHouseAddedData, PickupFixtureRequest,
                PlaceFixtureRequest, PlaceNewFixtureRequest, PlacedFixture,
                PreviewByItemDefinitionIdRequest, RequestPlayerHouseList, RoomInstances,
                SetEditMode, TopPopulationRequestData, TopPopulationResponseEntry, Unknown1,
                UpdateFixturePositionData,
            },
            item::{BaseAttachmentGroup, Item, ItemDefinition, MarketData, WieldType},
            player_update::{AddNpc, Hostility, Icon, RemoveStandard},
            tunnel::TunneledPacket,
            GamePacket, Pos, Target,
        },
        Broadcast, GameServer, ProcessPacketError, ProcessPacketErrorType,
    },
    info, teleport_to_zone,
};

use super::{
    character::{Character, CharacterType, CurrentFixture, PreviousFixture},
    guid::{GuidTableIndexer, IndexedGuid},
    lock_enforcer::{
        CharacterLockRequest, CharacterTableWriteHandle, ZoneLockEnforcer, ZoneLockRequest,
    },
    unique_guid::{
        npc_guid, player_guid, shorten_zone_index, zone_instance_guid, zone_template_guid,
        FIXTURE_DISCRIMINANT,
    },
    zone::{House, ZoneInstance},
};

static PENDING_FIXTURE_PACKETS: LazyLock<Mutex<HashMap<u32, VecDeque<Vec<u8>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

const FIXTURE_BATCH_SIZE: usize = 90;

pub fn enqueue_fixture_packets(player: u32, packets: Vec<Vec<u8>>) {
    if packets.is_empty() {
        return;
    }
    let mut guard = PENDING_FIXTURE_PACKETS.lock().unwrap();
    let queue = guard.entry(player).or_insert_with(VecDeque::new);
    for pkt in packets {
        queue.push_back(pkt);
    }
    info!(
        "[HOUSING] queued {} fixture packet(s) for batched delivery to player {}",
        queue.len(),
        player
    );
}

pub fn drain_fixture_batches() -> Vec<Broadcast> {
    let mut guard = PENDING_FIXTURE_PACKETS.lock().unwrap();
    let mut broadcasts = Vec::new();
    let mut empty_players = Vec::new();

    for (&player, queue) in guard.iter_mut() {
        if queue.is_empty() {
            empty_players.push(player);
            continue;
        }
        let batch_size = FIXTURE_BATCH_SIZE.min(queue.len());
        let batch: Vec<Vec<u8>> = queue.drain(..batch_size).collect();
        broadcasts.push(Broadcast::Single(player, batch));
        if queue.is_empty() {
            empty_players.push(player);
        }
    }

    for player in empty_players {
        guard.remove(&player);
    }

    broadcasts
}

pub fn clear_pending_fixtures(player: u32) {
    PENDING_FIXTURE_PACKETS.lock().unwrap().remove(&player);
}

static PENDING_HIGHSCORE_PACKETS: LazyLock<Mutex<HashMap<u32, VecDeque<Vec<u8>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

const HIGHSCORE_BATCH_SIZE: usize = 20;

pub fn enqueue_highscore_packets(player: u32, packets: Vec<Vec<u8>>) {
    if packets.is_empty() {
        return;
    }
    let mut guard = PENDING_HIGHSCORE_PACKETS.lock().unwrap();
    let queue = guard.entry(player).or_insert_with(VecDeque::new);
    for pkt in packets {
        queue.push_back(pkt);
    }
    info!(
        "[MINIGAME-SCORE] queued {} high-score packet(s) for batched delivery to player {}",
        queue.len(),
        player
    );
}

pub fn drain_highscore_batches() -> Vec<Broadcast> {
    let mut guard = PENDING_HIGHSCORE_PACKETS.lock().unwrap();
    let mut broadcasts = Vec::new();
    let mut empty_players = Vec::new();

    for (&player, queue) in guard.iter_mut() {
        if queue.is_empty() {
            empty_players.push(player);
            continue;
        }
        let batch_size = HIGHSCORE_BATCH_SIZE.min(queue.len());
        let batch: Vec<Vec<u8>> = queue.drain(..batch_size).collect();
        broadcasts.push(Broadcast::Single(player, batch));
        if queue.is_empty() {
            empty_players.push(player);
        }
    }

    for player in empty_players {
        guard.remove(&player);
    }

    broadcasts
}

pub fn clear_pending_highscores(player: u32) {
    PENDING_HIGHSCORE_PACKETS.lock().unwrap().remove(&player);
}

static PREVIEW_FIXTURE_COUNTER: AtomicU16 = AtomicU16::new(0x4000);

const EXIT_ZONE_TEMPLATE: u8 = 24;

fn next_fixture_index() -> u16 {
    let index = PREVIEW_FIXTURE_COUNTER.fetch_add(1, Ordering::Relaxed);

    if index == u16::MAX {
        PREVIEW_FIXTURE_COUNTER.store(0x4000, Ordering::Relaxed);
    }
    index
}

struct Placement {
    item_def_id: u32,
    instance_guid: u64,

    owner: u32,

    db_id: Option<i32>,

    placed: bool,
}

static PLACEMENTS: LazyLock<Mutex<HashMap<u64, Placement>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

static PENDING_PLACEMENT: LazyLock<Mutex<HashMap<u32, u32>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn resolve_owned_house(sender: u32, game_server: &GameServer) -> Result<u64, ProcessPacketError> {
    game_server
        .lock_enforcer()
        .read_characters(|_| CharacterLockRequest {
            read_guids: Vec::new(),
            write_guids: Vec::new(),
            character_consumer: |characters_table_read_handle,
                                 _,
                                 _,
                                 minigame_data_lock_enforcer| {
                let Some((_, instance_guid, _)) =
                    characters_table_read_handle.index1(player_guid(sender))
                else {
                    return Err(ProcessPacketError::new(
                        ProcessPacketErrorType::ConstraintViolated,
                        format!("Non-existent player {} tried a housing edit action", sender),
                    ));
                };

                let zones_lock_enforcer: ZoneLockEnforcer = minigame_data_lock_enforcer.into();
                zones_lock_enforcer.read_zones(|_| ZoneLockRequest {
                    read_guids: vec![instance_guid],
                    write_guids: Vec::new(),
                    zone_consumer: |_, zones_read, _| {
                        let Some(zone_read_handle) = zones_read.get(&instance_guid) else {
                            return Err(ProcessPacketError::new(
                                ProcessPacketErrorType::ConstraintViolated,
                                format!("Player {} edit action but not in any zone", sender),
                            ));
                        };
                        let Some(house) = &zone_read_handle.house_data else {
                            return Err(ProcessPacketError::new(
                                ProcessPacketErrorType::ConstraintViolated,
                                format!("Player {} edit action outside of a house", sender),
                            ));
                        };
                        if house.owner != sender {
                            return Err(ProcessPacketError::new(
                                ProcessPacketErrorType::ConstraintViolated,
                                format!("Player {} tried to edit a house they don't own", sender),
                            ));
                        }
                        Ok(instance_guid)
                    },
                })
            },
        })
}

fn model_id_for_item(item_def_id: u32) -> u32 {
    match item_def_id {
        6 => 1417,
        7 => 1419,
        8 => 1420,
        9 => 1418,
        10 => 1416,

        700001..=799999 => item_def_id - 700000,
        other => other,
    }
}

fn inventory_refresh_packet(
    item_def_id: u32,
    quantity: u32,
    definition: ItemDefinition,
) -> Vec<u8> {
    GamePacket::serialize(&TunneledPacket {
        unknown1: true,
        inner: AddItems {
            data: AddItemsData {
                item: Item {
                    definition_id: item_def_id,
                    tint: 0,
                    guid: item_def_id,
                    quantity,
                    num_consumed: 0,
                    last_use_time: 0,
                    market_data: MarketData::None,
                    unknown2: false,
                },
                definition,
            },
        },
    })
}

fn yaw_to_direction(yaw: f32) -> Pos {
    Pos {
        x: yaw.cos(),
        y: 0.0,
        z: yaw.sin(),
        w: 0.0,
    }
}

fn stored_rot_to_direction(rot_x: f32) -> Pos {
    yaw_to_direction(rot_x)
}

fn placed_fixture(
    fixture_guid: u64,
    house_guid: u64,
    fixture: &CurrentFixture,
    pos: Pos,
    rot: Pos,
    unknown1: Pos,
    scale: f32,
) -> PlacedFixture {
    PlacedFixture {
        fixture_guid,
        house_guid,
        fixture_asset_id: fixture.item_def_id,
        unknown2: 0.0,
        pos,
        rot,
        unknown1,
        npc_guid: fixture_guid,
        item_def_id: fixture.item_def_id,
        unknown3: 0,
        base_attachment_group: BaseAttachmentGroup {
            unknown1: 0,
            unknown2: "".to_string(),
            unknown3: "".to_string(),
            unknown4: 0,
            unknown5: "".to_string(),
        },
        unknown4: "".to_string(),
        unknown5: "".to_string(),
        unknown6: 0,
        unknown7: "".to_string(),
        unknown8: false,
        unknown9: 0,
        scale,
    }
}

fn fixture_item_list(fixtures: &[PreviousFixture], house_guid: u64) -> Vec<u8> {
    let mut unknown1 = Vec::new();
    let mut unknown2 = Vec::new();

    for (index, fixture) in fixtures.iter().enumerate() {
        unknown1.push(Unknown1 {
            fixture_guid: npc_guid(FIXTURE_DISCRIMINANT, house_guid, index as u16),
            item_def_id: fixture.item_def_id,
            unknown1: 0,
            unknown2: vec![],
            unknown3: 0,
            unknown4: 0,
        });
        unknown2.push(FixtureAssetData {
            fixture_asset_id: fixture.item_def_id,
            item_def_id: fixture.item_def_id,
            unknown2: 1,
            model_id: fixture.model_id,
            unknown3: false,
            unknown4: false,
            unknown5: false,
            unknown6: false,
            unknown7: false,
            unknown8: "".to_string(),
            min_scale: 0.5,
            max_scale: 2.0,
            unknown11: 0,
        });
    }

    GamePacket::serialize(&TunneledPacket {
        unknown1: true,
        inner: HouseItemList { unknown1, unknown2 },
    })
}

fn fixture_asset_packet(item_def_id: u32, model_id: u32) -> Vec<u8> {
    GamePacket::serialize(&TunneledPacket {
        unknown1: true,
        inner: FixtureAsset {
            model_id,
            item_guid: item_def_id,
            unknown3: FixtureAssetData {
                fixture_asset_id: item_def_id,
                item_def_id,
                unknown2: 1,
                model_id,
                unknown3: false,
                unknown4: false,
                unknown5: false,
                unknown6: true,
                unknown7: false,
                unknown8: "".to_string(),
                min_scale: 0.5,
                max_scale: 2.0,
                unknown11: 0,
            },
            texture_alias: "".to_string(),
            tint_alias: "".to_string(),
            unknown6: 0,
            unknown7: 0,
            unknown8: "".to_string(),
            unknown9: vec![],
            unknown10: 0,
            unknown11: 0,
        },
    })
}

fn fixture_position_update_packet(
    fixture_guid: u64,
    pos: Pos,
    rot_x: f32,
    rot_y: f32,
    rot_z: f32,
) -> Vec<u8> {
    GamePacket::serialize(&TunneledPacket {
        unknown1: true,
        inner: UpdateFixturePositionData {
            fixture_guid,
            pos,
            rot: Pos {
                x: rot_x,
                y: rot_y,
                z: rot_z,
                w: 0.0,
            },
        },
    })
}

fn fixture_update_packet(
    house_guid: u64,
    fixture_guid: u64,
    fixture: &CurrentFixture,
    pos: Pos,
    rot: Pos,
    unknown1: Pos,
    scale: f32,
) -> Vec<u8> {
    GamePacket::serialize(&TunneledPacket {
        unknown1: true,
        inner: FixtureUpdate {
            placed_fixture: placed_fixture(
                fixture_guid,
                house_guid,
                fixture,
                pos,
                rot,
                unknown1,
                scale,
            ),
            unknown1: Unknown1 {
                fixture_guid,
                item_def_id: fixture.item_def_id,
                unknown1: 0,
                unknown2: vec![],
                unknown3: 0,
                unknown4: 0,
            },
            unknown2: FixtureAssetData {
                fixture_asset_id: fixture.item_def_id,
                item_def_id: fixture.item_def_id,
                unknown2: 1,
                model_id: fixture.model_id,
                unknown3: false,
                unknown4: false,
                unknown5: false,
                unknown6: true,
                unknown7: false,
                unknown8: "".to_string(),
                min_scale: 0.5,
                max_scale: 2.0,
                unknown11: 0,
            },
            unknown3: vec![],
            unknown4: 0,
            unknown5: 0,
            unknown6: 0,
        },
    })
}

pub fn fixture_packets(
    house_guid: u64,
    fixture_guid: u64,
    fixture: &CurrentFixture,
    pos: Pos,
    rot: Pos,
    scale: f32,
) -> Vec<Vec<u8>> {
    fixture_packets_with_unknown1(
        house_guid,
        fixture_guid,
        fixture,
        pos,
        rot,
        Pos {
            x: 0.0,
            y: 0.0,
            z: 0.0,
            w: 0.0,
        },
        scale,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn fixture_packets_with_unknown1(
    house_guid: u64,
    fixture_guid: u64,
    fixture: &CurrentFixture,
    pos: Pos,
    rot: Pos,
    unknown1: Pos,
    scale: f32,
) -> Vec<Vec<u8>> {
    let rot_euler = Pos {
        x: rot.x,
        y: rot.y,
        z: rot.z,
        w: 0.0,
    };
    vec![
        fixture_update_packet(
            house_guid,
            fixture_guid,
            fixture,
            pos,
            rot_euler,
            unknown1,
            scale,
        ),
        fixture_add_npc_packet(fixture_guid, fixture, pos, rot, scale),
        fixture_position_update_packet(fixture_guid, pos, rot.x, rot.y, rot.z),
    ]
}

fn fixture_move_packets(
    house_guid: u64,
    fixture_guid: u64,
    fixture: &CurrentFixture,
    pos: Pos,
    rot: Pos,
    scale: f32,
) -> Vec<Vec<u8>> {
    let mut packets = vec![fixture_remove_packet(fixture_guid)];
    packets.extend(fixture_packets(
        house_guid,
        fixture_guid,
        fixture,
        pos,
        rot,
        scale,
    ));
    packets
}

fn insert_fixture_character(
    characters: &mut CharacterTableWriteHandle<'_>,
    fixture_guid: u64,
    instance_guid: u64,
    fixture: &CurrentFixture,
    pos: Pos,
    rot: Pos,
    scale: f32,
) {
    if let Some(lock) = characters.get(fixture_guid) {
        let mut write = lock.write();
        write.stats.pos = pos;
        write.stats.rot = rot;
        write.stats.scale = scale;
        return;
    }
    characters.insert(Character::new(
        fixture_guid,
        pos,
        rot,
        scale,
        CharacterType::Fixture(instance_guid, fixture.clone()),
        None,
        None,
        0.0,
        0.0,
        0.0,
        instance_guid,
        WieldType::None,
        0,
        HashMap::new(),
        Vec::new(),
        None,
    ));
}

fn remove_fixture_character(characters: &mut CharacterTableWriteHandle<'_>, fixture_guid: u64) {
    characters.remove(fixture_guid);
}

fn fixture_remove_packet(fixture_guid: u64) -> Vec<u8> {
    GamePacket::serialize(&TunneledPacket {
        unknown1: true,
        inner: RemoveStandard { guid: fixture_guid },
    })
}

fn sync_zone_fixtures_on_reentry(
    instance_guid: u64,
    fixtures: &[PreviousFixture],
    fixture_guids: &[u64],
    characters: &mut CharacterTableWriteHandle<'_>,
) -> Vec<Broadcast> {
    let mut spawn_packets: Vec<Vec<u8>> = Vec::new();

    for (index, fixture) in fixtures.iter().enumerate() {
        let fixture_guid = fixture_guids
            .get(index)
            .copied()
            .unwrap_or_else(|| npc_guid(FIXTURE_DISCRIMINANT, instance_guid, index as u16));

        if characters.get(fixture_guid).is_some() {
            continue;
        }

        let current = fixture.as_current_fixture();
        insert_fixture_character(
            characters,
            fixture_guid,
            instance_guid,
            &current,
            fixture.pos,
            fixture.rot,
            fixture.scale,
        );
        spawn_packets.extend(fixture_packets(
            instance_guid,
            fixture_guid,
            &current,
            fixture.pos,
            fixture.rot,
            fixture.scale,
        ));
    }

    if spawn_packets.is_empty() {
        return Vec::new();
    }

    let players = ZoneInstance::all_players_in_instance(instance_guid, characters);
    info!(
        "[HOUSING] re-entry sync: broadcasting {} missing fixture(s) to {} player(s) in zone {}",
        spawn_packets.len() / 3,
        players.len(),
        instance_guid
    );
    vec![Broadcast::Multi(players, spawn_packets)]
}

fn fixture_add_npc_packet(
    fixture_guid: u64,
    fixture: &CurrentFixture,
    pos: Pos,
    rot: Pos,
    scale: f32,
) -> Vec<u8> {
    let identity_tilt = Pos {
        x: 0.0,
        y: 0.0,
        z: 0.0,
        w: 1.0,
    };
    GamePacket::serialize(&TunneledPacket {
        unknown1: true,
        inner: AddNpc {
            guid: fixture_guid,
            name_id: 0,
            model_id: fixture.model_id,
            unknown3: false,
            chat_text_color: Character::DEFAULT_CHAT_TEXT_COLOR,
            chat_bubble_color: Character::DEFAULT_CHAT_BUBBLE_COLOR,
            chat_scale: 1,
            scale,
            pos,
            rot,
            spawn_animation_id: 1,
            attachments: vec![],
            hostility: Hostility::Neutral,
            unknown10: 0,
            texture_alias: fixture.texture_alias.clone(),
            tint_name: "".to_string(),
            tint_id: 0,
            unknown11: true,
            offset_y: 0.0,
            composite_effect: 0,
            wield_type: WieldType::None,
            name_override: "".to_string(),
            hide_name: true,
            name_offset_x: 0.0,
            name_offset_y: 0.0,
            name_offset_z: 0.0,
            terrain_object_id: 0,
            enable_attachments: false,
            speed: 0.0,
            unknown21: false,
            interactable_size_pct: 100,
            unknown23: -1,
            unknown24: -1,
            looping_animation_id: -1,
            unknown26: true,
            disable_gravity: true,
            sub_title_id: 0,
            one_shot_animation_id: -1,
            temporary_appearance: 0,
            effects: vec![],
            disable_interact_popup: false,
            unknown33: 0,
            unknown34: false,
            show_health: false,
            hide_despawn_fade: false,

            enable_tilt: true,
            base_attachment_group: BaseAttachmentGroup {
                unknown1: 0,
                unknown2: "".to_string(),
                unknown3: "".to_string(),
                unknown4: 0,
                unknown5: "".to_string(),
            },
            tilt: identity_tilt,
            unknown40: 0,
            bounce_area_id: -1,
            image_set_id: 0,
            collision: true,
            rider_guid: 0,

            npc_type: 0,
            interact_popup_radius: 0.0,
            target: Target::default(),
            variables: vec![],
            rail_id: 0,
            rail_elapsed_seconds: 0.0,
            rail_offset: Pos {
                x: 0.0,
                y: 0.0,
                z: 0.0,
                w: 0.0,
            },
            unknown54: 0,
            rail_unknown1: 0.0,
            rail_unknown2: 0.0,
            rail_unknown3: 0.0,
            pet_customization_model_name1: "".to_string(),
            pet_customization_model_name2: "".to_string(),
            pet_customization_model_name3: "".to_string(),
            override_terrain_model: false,
            hover_glow: 0,
            hover_description: 0,
            fly_over_effect: 0,
            unknown65: 0,
            unknown66: 0,
            unknown67: 0,
            disable_move_to_interact: false,
            unknown69: 0.0,
            unknown70: 0.0,
            unknown71: 0,
            icon_id: Icon::None,
        },
    })
}

pub fn fixture_spawn_packets_for_zone(zone: &ZoneInstance) -> Vec<Vec<u8>> {
    let Some(house) = &zone.house_data else {
        return Vec::new();
    };
    let mut packets = Vec::new();
    for (index, fixture) in house.fixtures.iter().enumerate() {
        let fixture_guid = house
            .fixture_guids
            .get(index)
            .copied()
            .unwrap_or_else(|| npc_guid(FIXTURE_DISCRIMINANT, zone.guid(), index as u16));
        let current = fixture.as_current_fixture();
        packets.extend(fixture_packets(
            zone.guid(),
            fixture_guid,
            &current,
            fixture.pos,
            fixture.rot,
            fixture.scale,
        ));
    }
    packets
}

fn build_instance_placed_fixtures(house: &House, house_guid: u64) -> Vec<InstancePlacedFixture> {
    house
        .fixtures
        .iter()
        .enumerate()
        .map(|(index, fixture)| {
            let fixture_guid = house
                .fixture_guids
                .get(index)
                .copied()
                .unwrap_or_else(|| npc_guid(FIXTURE_DISCRIMINANT, house_guid, index as u16));
            let rot_euler = Pos {
                x: fixture.rot.x,
                y: fixture.rot.y,
                z: fixture.rot.z,
                w: 0.0,
            };
            InstancePlacedFixture {
                unknown1: index as u32,
                placed_fixture: placed_fixture(
                    fixture_guid,
                    house_guid,
                    &fixture.as_current_fixture(),
                    fixture.pos,
                    rot_euler,
                    Pos {
                        x: 0.0,
                        y: 0.0,
                        z: 0.0,
                        w: 0.0,
                    },
                    fixture.scale,
                ),
            }
        })
        .collect()
}

pub fn prepare_init_house_packets(
    sender: u32,
    zone: &ZoneInstance,
    house: &House,
) -> Result<Vec<Vec<u8>>, ProcessPacketError> {
    if house.is_locked && sender != house.owner {
        return Err(ProcessPacketError::new(
            ProcessPacketErrorType::ConstraintViolated,
            format!(
                "Player {} tried to enter locked house {}",
                sender,
                zone.guid()
            ),
        ));
    }

    let mut packets = vec![
        GamePacket::serialize(&TunneledPacket {
            unknown1: true,
            inner: HouseInstanceData {
                inner: InnerInstanceData {
                    house_guid: zone.guid(),
                    owner_guid: player_guid(house.owner),
                    owner_name: house.owner_name.clone(),
                    unknown3: 0,
                    house_name: zone.template_name,
                    player_given_name: house.custom_name.clone(),
                    unknown4: 0,
                    max_fixtures: 10000,
                    unknown6: 0,
                    placed_fixture: vec![],
                    unknown7: false,
                    unknown8: 0,
                    unknown9: 0,
                    unknown10: false,
                    unknown11: 0,
                    unknown12: false,
                    build_areas: house.build_areas.clone(),
                    house_icon: zone.icon,
                    unknown14: false,
                    unknown15: false,
                    unknown16: false,
                    unknown17: 0,
                    unknown18: 0,
                },
                rooms: RoomInstances {
                    unknown1: vec![],
                    unknown2: vec![],
                },
            },
        }),
        GamePacket::serialize(&TunneledPacket {
            unknown1: true,
            inner: HouseInfo {
                edit_mode_enabled: false,
                unknown2: 0,
                unknown3: true,
                fixtures: house.fixtures.len() as u32,
                unknown5: 0,
                unknown6: 0,
                unknown7: 0,
            },
        }),
        GamePacket::serialize(&TunneledPacket {
            unknown1: true,
            inner: HouseZoneData {
                not_editable: false,
                unknown2: 0,
                description: HouseDescription {
                    owner_guid: player_guid(house.owner),
                    house_guid: zone.guid(),
                    house_name: zone.template_name,
                    player_given_name: house.custom_name.clone(),
                    owner_name: house.owner_name.clone(),
                    icon_id: zone.icon,
                    unknown5: false,
                    fixture_count: house.fixtures.len() as u32,
                    unknown7: 0,
                    furniture_score: 0,
                    is_locked: house.is_locked,
                    unknown10: "".to_string(),
                    unknown11: "".to_string(),
                    rating: house.rating,
                    total_votes: house.total_votes,
                    is_published: house.is_published,
                    is_rateable: house.is_rateable,
                    unknown16: 0,
                    unknown17: 0,
                },
            },
        }),
    ];

    Ok(packets)
}

pub fn process_housing_packet(
    sender: u32,
    game_server: &GameServer,
    cursor: &mut Cursor<&[u8]>,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    let raw_op_code = cursor.read_u16::<LittleEndian>()?;
    match HousingOpCode::try_from(raw_op_code) {
        Ok(op_code) => match op_code {
            HousingOpCode::PreviewByItemDefinitionId => {
                let request: PreviewByItemDefinitionIdRequest =
                    DeserializePacket::deserialize(cursor)?;
                let item_def_id = request.item_def_id;
                let model_id = model_id_for_item(item_def_id);

                game_server.lock_enforcer().read_characters(|_| CharacterLockRequest {
                    read_guids: vec![player_guid(sender)],
                    write_guids: Vec::new(),
                    character_consumer: |_, characters_read, _, minigame_data_lock_enforcer| {
                        let Some(character) = characters_read.get(&player_guid(sender)) else {
                            return Err(ProcessPacketError::new(ProcessPacketErrorType::ConstraintViolated, format!("Non-existent player {} tried to preview a fixture", sender)));
                        };
                        let (_, instance_guid, _) = character.index1();

                        let zones_lock_enforcer: ZoneLockEnforcer = minigame_data_lock_enforcer.into();
                        let packets = zones_lock_enforcer.read_zones(|_| ZoneLockRequest {
                            read_guids: vec![instance_guid],
                            write_guids: Vec::new(),
                            zone_consumer: |_, zones_read, _| {
                                let Some(zone_read_handle) = zones_read.get(&instance_guid) else {
                                    return Err(ProcessPacketError::new(ProcessPacketErrorType::ConstraintViolated, format!("Player {} tried to preview a fixture but is not in any zone", sender)));
                                };

                                let Some(house) = &zone_read_handle.house_data else {
                                    return Err(ProcessPacketError::new(ProcessPacketErrorType::ConstraintViolated, format!("Player {} tried to preview a fixture outside of a house", sender)));
                                };

                                if house.owner != sender {
                                    return Err(ProcessPacketError::new(ProcessPacketErrorType::ConstraintViolated, format!("Player {} tried to preview a fixture in a house they don't own", sender)));
                                }

                                PENDING_PLACEMENT.lock().unwrap().insert(sender, item_def_id);
                                crate::info!(
                                    "[HOUSING] preview(cursor) item_def_id={} model_id={} for player {}",
                                    item_def_id, model_id, sender
                                );
                                Ok(vec![fixture_asset_packet(item_def_id, model_id)])
                            },
                        })?;

                        Ok(vec![Broadcast::Single(sender, packets)])
                    },
                })
            }
            HousingOpCode::SetEditMode => {
                let set_edit_mode: SetEditMode = DeserializePacket::deserialize(cursor)?;
                game_server.lock_enforcer().read_characters(|_| CharacterLockRequest {
                    read_guids: Vec::new(),
                    write_guids: Vec::new(),
                    character_consumer: |characters_table_read_handle, _, _, minigame_data_lock_enforcer| {
                        let Some((_, instance_guid, _)) = characters_table_read_handle.index1(player_guid(sender)) else {
                            return Err(ProcessPacketError::new(ProcessPacketErrorType::ConstraintViolated, format!("Non-existent player {} tried to set edit mode", sender)));
                        };

                        let zones_lock_enforcer: ZoneLockEnforcer = minigame_data_lock_enforcer.into();
                        let packets = zones_lock_enforcer.read_zones(|_| ZoneLockRequest {
                            read_guids: vec![instance_guid],
                            write_guids: Vec::new(),
                            zone_consumer: |_, zones_read, _| {
                                let Some(zone_read_handle) = zones_read.get(&instance_guid) else {
                                    return Err(ProcessPacketError::new(ProcessPacketErrorType::ConstraintViolated, format!(
                                        "Player {} tried to set edit mode but is not in any zone",
                                        sender
                                    )));
                                };

                                let Some(house) = &zone_read_handle.house_data else {
                                    return Err(ProcessPacketError::new(ProcessPacketErrorType::ConstraintViolated, format!(
                                        "Player {} tried to set edit mode outside of a house",
                                        sender
                                    )));
                                };

                                if house.owner != sender {
                                    return Err(ProcessPacketError::new(ProcessPacketErrorType::ConstraintViolated, format!(
                                        "Player {} tried to set edit mode in a house they don't own",
                                        sender
                                    )));
                                }

                                Ok(vec![GamePacket::serialize(&TunneledPacket {
                                    unknown1: true,
                                    inner: HouseInfo {
                                        edit_mode_enabled: set_edit_mode.enabled,
                                        unknown2: 0,
                                        unknown3: true,
                                        fixtures: house.fixtures.len() as u32,
                                        unknown5: 0,
                                        unknown6: 0,
                                        unknown7: 0,
                                    },
                                })])
                            },
                        })?;

                        Ok(vec![Broadcast::Single(sender, packets)])
                    },
                })
            }
            HousingOpCode::RequestPlayerHouseList => {
                let request = RequestPlayerHouseList::deserialize(cursor)?;
                let instances = build_player_house_list(game_server, request.player_guid);
                Ok(vec![Broadcast::Single(
                    sender,
                    vec![GamePacket::serialize(&TunneledPacket {
                        unknown1: true,
                        inner: HouseInstanceList {
                            instances,
                            requested_player_guid: request.player_guid,
                        },
                    })],
                )])
            }
            HousingOpCode::EnterRequest => {
                let enter_request: EnterRequest = DeserializePacket::deserialize(cursor)?;

                game_server.lock_enforcer().write_characters(
                    |characters_table_write_handle, minigame_data_lock_enforcer| {
                        let zones_lock_enforcer: ZoneLockEnforcer<'_> =
                            minigame_data_lock_enforcer.into();
                        zones_lock_enforcer.write_zones(|zones_table_write_handle| {

                            if zones_table_write_handle
                                .get(enter_request.house_guid)
                                .is_none()
                            {
                                let template_guid = zone_template_guid(enter_request.house_guid);
                                let Some(template) =
                                    game_server.read_zone_templates().get(&template_guid)
                                else {
                                    return Err(ProcessPacketError::new(
                                        ProcessPacketErrorType::ConstraintViolated,
                                        format!(
                                            "Tried to enter house with unknown template {}",
                                            template_guid
                                        ),
                                    ));
                                };

                                zones_table_write_handle.insert(ZoneInstance::new_house(
                                    enter_request.house_guid,
                                    template,
                                    lookup_house(game_server, sender, enter_request.house_guid)?,
                                    characters_table_write_handle,
                                ));
                            } else {

                                if let Some(zone_lock) =
                                    zones_table_write_handle.get(enter_request.house_guid)
                                {
                                    let fresh =
                                        lookup_house(game_server, sender, enter_request.house_guid)?;
                                    let mut zone_write = zone_lock.write();
                                    if let Some(house) = &mut zone_write.house_data {
                                        info!(
                                            "[HOUSING] refreshing cached house {} from DB: name='{}' locked={} published={} fixtures={} (was name='{}' locked={} published={} fixtures={})",
                                            enter_request.house_guid,
                                            fresh.custom_name, fresh.is_locked, fresh.is_published, fresh.fixtures.len(),
                                            house.custom_name, house.is_locked, house.is_published, house.fixtures.len(),
                                        );
                                        house.custom_name = fresh.custom_name;
                                        house.is_locked = fresh.is_locked;
                                        house.is_published = fresh.is_published;
                                        house.is_rateable = fresh.is_rateable;
                                        house.rating = fresh.rating;
                                        house.total_votes = fresh.total_votes;
                                        house.fixtures = fresh.fixtures;
                                        house.fixture_guids = fresh.fixture_guids;
                                    }
                                }
                            }

                            let Some(zone_read_handle) =
                                zones_table_write_handle.get(enter_request.house_guid)
                            else {
                                return Err(ProcessPacketError::new(
                                    ProcessPacketErrorType::ConstraintViolated,
                                    format!("Unable to create house {}", enter_request.house_guid),
                                ));
                            };

                            let reentry_sync = zone_read_handle.read().house_data.as_ref().map(|house| {
                                sync_zone_fixtures_on_reentry(
                                    enter_request.house_guid,
                                    &house.fixtures,
                                    &house.fixture_guids,
                                    characters_table_write_handle,
                                )
                            }).unwrap_or_default();

                            let result: Result<Vec<Broadcast>, ProcessPacketError> =
                                teleport_to_zone!(
                                    characters_table_write_handle,
                                    sender,
                                    zones_table_write_handle,
                                    &zone_read_handle.read(),
                                    None,
                                    None,
                                    game_server.mounts(),
                                    game_server,
                                )
                                .map(|mut broadcasts| {
                                    broadcasts.extend(reentry_sync);
                                    broadcasts
                                });
                            result
                        })
                    },
                )
            }
            HousingOpCode::TopPopulationRequest => {
                let request: TopPopulationRequestData = DeserializePacket::deserialize(cursor)?;
                let houses = build_all_house_list(game_server);
                info!(
                    "[HOUSING] TopPopulationRequest filter={} player_guid={} from player {} - returning {} houses",
                    request.filter, request.player_guid, sender, houses.len()
                );
                let packets: Vec<Vec<u8>> = houses
                    .into_iter()
                    .map(|house| {
                        GamePacket::serialize(&TunneledPacket {
                            unknown1: true,
                            inner: TopPopulationResponseEntry {
                                field2: 0,
                                unknown1: request.player_guid,
                                unknown2: 0,
                                house,
                            },
                        })
                    })
                    .collect();
                Ok(vec![Broadcast::Single(sender, packets)])
            }
            HousingOpCode::ExitHouse => game_server.lock_enforcer().write_characters(
                |characters_table_write_handle, minigame_data_lock_enforcer| {
                    let zones_lock_enforcer: ZoneLockEnforcer<'_> =
                        minigame_data_lock_enforcer.into();
                    zones_lock_enforcer.write_zones(|zones_table_write_handle| {
                        let instance_guid = game_server.get_or_create_instance(
                            characters_table_write_handle,
                            zones_table_write_handle,
                            EXIT_ZONE_TEMPLATE,
                            1,
                        )?;
                        let Some(zone_read_handle) = zones_table_write_handle.get(instance_guid)
                        else {
                            return Ok(Vec::new());
                        };

                        teleport_to_zone!(
                            characters_table_write_handle,
                            sender,
                            zones_table_write_handle,
                            &zone_read_handle.read(),
                            None,
                            None,
                            game_server.mounts(),
                            game_server,
                        )
                    })
                },
            ),
            HousingOpCode::PlaceNewFixture => {
                let request: PlaceNewFixtureRequest = DeserializePacket::deserialize(cursor)?;
                let instance_guid = resolve_owned_house(sender, game_server)?;
                let item_def_id = request.item_def_id;

                PENDING_PLACEMENT.lock().unwrap().remove(&sender);

                let fixture_guid =
                    npc_guid(FIXTURE_DISCRIMINANT, instance_guid, next_fixture_index());
                PLACEMENTS.lock().unwrap().insert(
                    fixture_guid,
                    Placement {
                        item_def_id,
                        instance_guid,
                        owner: sender,
                        db_id: None,
                        placed: false,
                    },
                );

                let fixture = CurrentFixture {
                    item_def_id,
                    model_id: model_id_for_item(item_def_id),
                    texture_alias: "".to_string(),
                };

                let mut fixture_spawn_packets: Vec<Vec<u8>> = fixture_packets(
                    instance_guid,
                    fixture_guid,
                    &fixture,
                    request.pos,
                    request.rot,
                    request.scale,
                );
                let mut owner_only_packets: Vec<Vec<u8>> = Vec::new();

                if let Some(repos) = game_server.player_repositories() {
                    let owner_full = player_guid(sender);
                    let (new_id, remaining) = crate::DB_RUNTIME.block_on(async {
                        let remaining = match repos
                            .inventory
                            .decrement_by_item_id(owner_full, item_def_id as i32)
                            .await
                        {
                            Ok(remaining) => {
                                debug!(
                                    "[HOUSING] consumed 1x item {} (remaining {}) for player {}",
                                    item_def_id, remaining, sender
                                );
                                Some(remaining)
                            }
                            Err(e) => {
                                info!(
                                    "[HOUSING] inventory decrement failed for item {}: {}",
                                    item_def_id, e
                                );
                                None
                            }
                        };
                        let id = repos
                            .house_fixtures
                            .add_placed_fixture(
                                owner_full,
                                item_def_id,
                                instance_guid,
                                request.pos.x,
                                request.pos.y,
                                request.pos.z,
                                request.rot.x,
                                request.rot.y,
                                request.rot.z,
                                request.rot.w,
                                request.scale,
                            )
                            .await;
                        (id, remaining)
                    });
                    if let Some(remaining) = remaining {
                        if let Some(def) = game_server.items().get(&item_def_id).cloned() {
                            owner_only_packets.push(inventory_refresh_packet(
                                item_def_id,
                                remaining as u32,
                                def,
                            ));
                        }
                    }
                    match new_id {
                        Ok(id) => {
                            if let Some(p) = PLACEMENTS.lock().unwrap().get_mut(&fixture_guid) {
                                p.placed = true;
                                p.db_id = Some(id);
                            }
                            info!(
                                "[HOUSING] placed fixture item={} guid={} id={} pos=({:.2},{:.2},{:.2},{:.2}) rot=({:.4},{:.4},{:.4},{:.4}) scale={:.3} for player {}",
                                item_def_id, fixture_guid, id,
                                request.pos.x, request.pos.y, request.pos.z, request.pos.w,
                                request.rot.x, request.rot.y, request.rot.z, request.rot.w,
                                request.scale, sender
                            );
                        }
                        Err(e) => info!(
                            "[HOUSING] failed to persist placed fixture item {}: {}",
                            item_def_id, e
                        ),
                    }
                }

                game_server.lock_enforcer().write_characters(
                    |characters_table_write_handle, minigame_data_lock_enforcer| {
                        insert_fixture_character(
                            characters_table_write_handle,
                            fixture_guid,
                            instance_guid,
                            &fixture,
                            request.pos,
                            request.rot,
                            request.scale,
                        );

                        let zones_lock_enforcer: ZoneLockEnforcer =
                            minigame_data_lock_enforcer.into();
                        zones_lock_enforcer.write_zones(|zones_table_write_handle| {
                            if let Some(zone_lock) = zones_table_write_handle.get(instance_guid) {
                                let mut zone_write = zone_lock.write();
                                if let Some(house) = &mut zone_write.house_data {
                                    house.fixtures.push(PreviousFixture {
                                        pos: request.pos,
                                        rot: request.rot,
                                        scale: request.scale,
                                        item_def_id,
                                        model_id: fixture.model_id,
                                        texture_alias: fixture.texture_alias.clone(),
                                    });
                                    house.fixture_guids.push(fixture_guid);
                                }
                            }
                            Ok::<(), ProcessPacketError>(())
                        })?;

                        let zone_players =
                            ZoneInstance::all_players_in_instance(
                                instance_guid,
                                characters_table_write_handle,
                            );
                        info!(
                            "[HOUSING] broadcasting new fixture item={} guid={} to {} player(s) in zone {}",
                            item_def_id, fixture_guid, zone_players.len(), instance_guid
                        );

                        let mut broadcasts = vec![Broadcast::Multi(
                            zone_players,
                            fixture_spawn_packets,
                        )];
                        if !owner_only_packets.is_empty() {
                            broadcasts.push(Broadcast::Single(sender, owner_only_packets));
                        }
                        Ok(broadcasts)
                    },
                )
            }
            HousingOpCode::PlaceFixture => {
                let request: PlaceFixtureRequest = DeserializePacket::deserialize(cursor)?;
                let instance_guid = resolve_owned_house(sender, game_server)?;

                let placement = {
                    let guard = PLACEMENTS.lock().unwrap();
                    guard
                        .get(&request.fixture_guid)
                        .map(|p| (p.db_id, p.owner, p.instance_guid))
                };
                let Some((db_id, owner, placement_instance)) = placement else {
                    info!(
                        "[HOUSING] move for unknown fixture guid {} (player {}) - ignoring",
                        request.fixture_guid, sender
                    );
                    return Ok(Vec::new());
                };

                if owner != sender || placement_instance != instance_guid {
                    return Err(ProcessPacketError::new(
                        ProcessPacketErrorType::ConstraintViolated,
                        format!(
                            "Player {} tried to move fixture {} that isn't theirs",
                            sender, request.fixture_guid
                        ),
                    ));
                }

                if let (Some(repos), Some(id)) = (game_server.player_repositories(), db_id) {
                    let fixture_repo =
                        PlayerHouseFixturesRepository::new(repos.house_fixtures.api().clone());
                    let pos_x = request.pos.x;
                    let pos_y = request.pos.y;
                    let pos_z = request.pos.z;
                    let rot_x = request.rot.x;
                    let rot_y = request.rot.y;
                    let rot_z = request.rot.z;
                    let rot_w = request.rot.w;
                    let scale = request.scale;
                    crate::DB_RUNTIME.spawn(async move {
                        if let Err(e) = fixture_repo
                            .update_placed_position(
                                id, pos_x, pos_y, pos_z, rot_x, rot_y, rot_z, rot_w, scale,
                            )
                            .await
                        {
                            crate::info!(
                                "[HOUSING] failed to persist fixture move id={}: {}",
                                id,
                                e
                            );
                        }
                    });
                }

                let item_def_id = {
                    let guard = PLACEMENTS.lock().unwrap();
                    guard
                        .get(&request.fixture_guid)
                        .map(|p| p.item_def_id)
                        .unwrap_or(0)
                };
                let fixture = CurrentFixture {
                    item_def_id,
                    model_id: model_id_for_item(item_def_id),
                    texture_alias: String::new(),
                };

                game_server.lock_enforcer().write_characters(
                    |characters_table_write_handle, minigame_data_lock_enforcer| {
                        insert_fixture_character(
                            characters_table_write_handle,
                            request.fixture_guid,
                            instance_guid,
                            &fixture,
                            request.pos,
                            request.rot,
                            request.scale,
                        );

                        let zones_lock_enforcer: ZoneLockEnforcer =
                            minigame_data_lock_enforcer.into();
                        zones_lock_enforcer.write_zones(|zones_table_write_handle| {
                            if let Some(zone_lock) = zones_table_write_handle.get(instance_guid) {
                                let mut zone_write = zone_lock.write();
                                if let Some(house) = &mut zone_write.house_data {
                                    if let Some(index) = house
                                        .fixture_guids
                                        .iter()
                                        .position(|g| *g == request.fixture_guid)
                                    {
                                        if let Some(entry) = house.fixtures.get_mut(index) {
                                            entry.pos = request.pos;
                                            entry.rot = request.rot;
                                            entry.scale = request.scale;
                                        }
                                    }
                                }
                            }
                            Ok::<(), ProcessPacketError>(())
                        })?;

                        let move_packets = fixture_move_packets(
                            instance_guid,
                            request.fixture_guid,
                            &fixture,
                            request.pos,
                            request.rot,
                            request.scale,
                        );
                        let other_players: Vec<u32> = ZoneInstance::all_players_in_instance(
                            instance_guid,
                            characters_table_write_handle,
                        )
                        .into_iter()
                        .filter(|player| *player != sender)
                        .collect();

                        if other_players.is_empty() {
                            return Ok(Vec::new());
                        }

                        info!(
                            "[HOUSING] broadcasting fixture move guid={} to {} other player(s) in zone {}",
                            request.fixture_guid,
                            other_players.len(),
                            instance_guid
                        );
                        Ok(vec![Broadcast::Multi(other_players, move_packets)])
                    },
                )
            }
            HousingOpCode::PickupFixture => {
                let request: PickupFixtureRequest = DeserializePacket::deserialize(cursor)?;
                let instance_guid = resolve_owned_house(sender, game_server)?;

                let placement = PLACEMENTS
                    .lock()
                    .unwrap()
                    .get(&request.fixture_guid)
                    .map(|p| (p.item_def_id, p.db_id, p.placed, p.owner));
                let Some((item_def_id, db_id, placed, owner)) = placement else {
                    info!(
                        "[HOUSING] pickup for unknown fixture guid {} (player {}) - ignoring",
                        request.fixture_guid, sender
                    );
                    return Ok(Vec::new());
                };

                if owner != sender {
                    return Err(ProcessPacketError::new(
                        ProcessPacketErrorType::ConstraintViolated,
                        format!(
                            "Player {} tried to pick up fixture {} that isn't theirs",
                            sender, request.fixture_guid
                        ),
                    ));
                }

                let remove_packets: Vec<Vec<u8>> =
                    vec![fixture_remove_packet(request.fixture_guid)];
                let mut owner_only_packets: Vec<Vec<u8>> = Vec::new();

                if let Some(repos) = game_server.player_repositories() {
                    let owner_full = player_guid(sender);
                    let new_qty = crate::DB_RUNTIME.block_on(async {
                        if let Some(id) = db_id {
                            if let Err(e) = repos.house_fixtures.delete_by_id(id).await {
                                info!("[HOUSING] failed to delete fixture id {}: {}", id, e);
                            }
                        }

                        if placed {
                            match repos
                                .inventory
                                .increment_by_item_id(owner_full, item_def_id as i32)
                                .await
                            {
                                Ok(q) => Some(q),
                                Err(e) => {
                                    info!(
                                        "[HOUSING] failed to return item {} to inventory: {}",
                                        item_def_id, e
                                    );
                                    None
                                }
                            }
                        } else {
                            None
                        }
                    });

                    if let Some(q) = new_qty {
                        if let Some(def) = game_server.items().get(&item_def_id).cloned() {
                            owner_only_packets.push(inventory_refresh_packet(
                                item_def_id,
                                q as u32,
                                def,
                            ));
                        }
                    }
                }

                PLACEMENTS.lock().unwrap().remove(&request.fixture_guid);
                info!(
                    "[HOUSING] picked up fixture item={} guid={} for player {}",
                    item_def_id, request.fixture_guid, sender
                );

                game_server.lock_enforcer().write_characters(
                    |characters_table_write_handle, minigame_data_lock_enforcer| {
                        remove_fixture_character(
                            characters_table_write_handle,
                            request.fixture_guid,
                        );

                        let zones_lock_enforcer: ZoneLockEnforcer =
                            minigame_data_lock_enforcer.into();
                        zones_lock_enforcer.write_zones(|zones_table_write_handle| {
                            if let Some(zone_lock) =
                                zones_table_write_handle.get(instance_guid)
                            {
                                let mut zone_write = zone_lock.write();
                                if let Some(house) = &mut zone_write.house_data {
                                    if let Some(index) = house
                                        .fixture_guids
                                        .iter()
                                        .position(|g| *g == request.fixture_guid)
                                    {
                                        house.fixture_guids.remove(index);
                                        house.fixtures.remove(index);
                                    }
                                }
                            }
                            Ok::<(), ProcessPacketError>(())
                        })?;

                        let zone_players = ZoneInstance::all_players_in_instance(
                            instance_guid,
                            characters_table_write_handle,
                        );
                        info!(
                            "[HOUSING] broadcasting fixture pickup guid={} to {} player(s) in zone {}",
                            request.fixture_guid,
                            zone_players.len(),
                            instance_guid
                        );

                        let mut broadcasts =
                            vec![Broadcast::Multi(zone_players, remove_packets)];
                        if !owner_only_packets.is_empty() {
                            broadcasts.push(Broadcast::Single(sender, owner_only_packets));
                        }
                        Ok(broadcasts)
                    },
                )
            }
            HousingOpCode::PickupAllFixtures => {
                let instance_guid = resolve_owned_house(sender, game_server)?;

                let mut to_remove: Vec<(u64, u32, Option<i32>, bool)> = Vec::new();
                {
                    let mut guard = PLACEMENTS.lock().unwrap();
                    guard.retain(|guid, p| {
                        if p.owner == sender && p.instance_guid == instance_guid {
                            to_remove.push((*guid, p.item_def_id, p.db_id, p.placed));
                            false
                        } else {
                            true
                        }
                    });
                }

                if to_remove.is_empty() {
                    info!("[HOUSING] pick-up-all: no fixtures for player {}", sender);
                    return Ok(Vec::new());
                }

                let remove_packets: Vec<Vec<u8>> = to_remove
                    .iter()
                    .map(|(guid, _, _, _)| fixture_remove_packet(*guid))
                    .collect();
                let mut owner_only_packets: Vec<Vec<u8>> = Vec::new();

                if let Some(repos) = game_server.player_repositories() {
                    let owner_full = player_guid(sender);

                    let final_qty = crate::DB_RUNTIME.block_on(async {
                        let mut qty: HashMap<u32, i32> = HashMap::new();
                        for (_, item_def_id, db_id, placed) in &to_remove {
                            if let Some(id) = db_id {
                                if let Err(e) = repos.house_fixtures.delete_by_id(*id).await {
                                    info!(
                                        "[HOUSING] pick-up-all: failed to delete fixture id {}: {}",
                                        id, e
                                    );
                                }
                            }
                            if *placed {
                                match repos
                                    .inventory
                                    .increment_by_item_id(owner_full, *item_def_id as i32)
                                    .await
                                {
                                    Ok(q) => {
                                        qty.insert(*item_def_id, q);
                                    }
                                    Err(e) => info!(
                                        "[HOUSING] pick-up-all: failed to return item {}: {}",
                                        item_def_id, e
                                    ),
                                }
                            }
                        }
                        qty
                    });
                    for (item_def_id, q) in final_qty {
                        if let Some(def) = game_server.items().get(&item_def_id).cloned() {
                            owner_only_packets.push(inventory_refresh_packet(
                                item_def_id,
                                q as u32,
                                def,
                            ));
                        }
                    }
                }

                info!(
                    "[HOUSING] picked up all {} fixtures for player {}",
                    to_remove.len(),
                    sender
                );

                game_server.lock_enforcer().write_characters(
                    |characters_table_write_handle, minigame_data_lock_enforcer| {
                        for (guid, _, _, _) in &to_remove {
                            remove_fixture_character(characters_table_write_handle, *guid);
                        }

                        let zones_lock_enforcer: ZoneLockEnforcer =
                            minigame_data_lock_enforcer.into();
                        zones_lock_enforcer.write_zones(|zones_table_write_handle| {
                            if let Some(zone_lock) =
                                zones_table_write_handle.get(instance_guid)
                            {
                                let mut zone_write = zone_lock.write();
                                if let Some(house) = &mut zone_write.house_data {
                                    house.fixtures.clear();
                                    house.fixture_guids.clear();
                                }
                            }
                            Ok::<(), ProcessPacketError>(())
                        })?;

                        let zone_players = ZoneInstance::all_players_in_instance(
                            instance_guid,
                            characters_table_write_handle,
                        );
                        info!(
                            "[HOUSING] broadcasting pick-up-all ({} fixtures) to {} player(s) in zone {}",
                            to_remove.len(),
                            zone_players.len(),
                            instance_guid
                        );

                        let mut broadcasts =
                            vec![Broadcast::Multi(zone_players, remove_packets)];
                        if !owner_only_packets.is_empty() {
                            broadcasts.push(Broadcast::Single(sender, owner_only_packets));
                        }
                        Ok(broadcasts)
                    },
                )
            }
            HousingOpCode::SubmitHouse => {
                info!(
                    "[HOUSING] SubmitHouse (0x0A) acknowledged but not persisted (no unpublish path in client) for player {}",
                    sender
                );
                Ok(Vec::new())
            }
            HousingOpCode::ChangeHouseName => {
                let request: ChangeHouseNameRequest = DeserializePacket::deserialize(cursor)?;
                let instance_guid = resolve_owned_house(sender, game_server)?;
                let owner_short = shorten_zone_index(instance_guid);
                let template_guid = zone_template_guid(instance_guid);
                let owner_full = player_guid(owner_short);

                if let Some(repos) = game_server.player_repositories() {
                    if let Err(e) = crate::DB_RUNTIME.block_on(async {
                        repos
                            .houses
                            .update_name(owner_full, template_guid as i32, &request.name)
                            .await
                    }) {
                        info!("[HOUSING] failed to update house name: {}", e);
                    }
                }
                info!(
                    "[HOUSING] renamed house instance={} to '{}' for player {}",
                    instance_guid, request.name, sender
                );

                send_house_zone_data_refresh(
                    sender,
                    instance_guid,
                    game_server,
                    None,
                    None,
                    Some(request.name),
                )
            }
            _ => {
                let mut buffer = Vec::new();
                cursor.read_to_end(&mut buffer)?;

                crate::info!(
                    "[HOUSING-CAPTURE] unhandled opcode {:?} (0x{:x}) len={} bytes={:02x?}",
                    op_code,
                    op_code as u16,
                    buffer.len(),
                    buffer
                );
                Err(ProcessPacketError::new(
                    ProcessPacketErrorType::UnknownOpCode,
                    format!("Unimplemented housing packet: {:?}, {:x?}", op_code, buffer),
                ))
            }
        },
        Err(_) => {
            let mut buffer = Vec::new();
            cursor.read_to_end(&mut buffer)?;
            crate::info!(
                "[HOUSING-CAPTURE] unknown opcode 0x{:x} len={} bytes={:02x?}",
                raw_op_code,
                buffer.len(),
                buffer
            );
            Err(ProcessPacketError::new(
                ProcessPacketErrorType::UnknownOpCode,
                format!("Unknown housing packet: {}, {:x?}", raw_op_code, buffer),
            ))
        }
    }
}

fn send_house_zone_data_refresh(
    sender: u32,
    instance_guid: u64,
    game_server: &GameServer,
    override_is_published: Option<bool>,
    override_is_locked: Option<bool>,
    override_name: Option<String>,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    game_server
        .lock_enforcer()
        .read_characters(|_| CharacterLockRequest {
            read_guids: Vec::new(),
            write_guids: Vec::new(),
            character_consumer: |_, _, _, minigame_data_lock_enforcer| {
                let zones_lock_enforcer: ZoneLockEnforcer = minigame_data_lock_enforcer.into();
                let packets: Vec<Vec<u8>> =
                    zones_lock_enforcer.read_zones(|_| ZoneLockRequest {
                        read_guids: vec![instance_guid],
                        write_guids: Vec::new(),
                        zone_consumer: |_, zones_read, _| {
                            let result = zones_read
                                .get(&instance_guid)
                                .and_then(|zone| {
                                    zone.house_data.as_ref().map(|house| (zone, house))
                                })
                                .map(|(zone, house)| {
                                    vec![GamePacket::serialize(&TunneledPacket {
                                        unknown1: true,
                                        inner: HouseZoneData {
                                            not_editable: false,
                                            unknown2: 0,
                                            description: HouseDescription {
                                                owner_guid: player_guid(house.owner),
                                                house_guid: zone.guid(),
                                                house_name: zone.template_name,
                                                player_given_name: override_name
                                                    .clone()
                                                    .unwrap_or_else(|| house.custom_name.clone()),
                                                owner_name: house.owner_name.clone(),
                                                icon_id: zone.icon,
                                                unknown5: false,
                                                fixture_count: house.fixtures.len() as u32,
                                                unknown7: 0,
                                                furniture_score: 0,
                                                is_locked: override_is_locked
                                                    .unwrap_or(house.is_locked),
                                                unknown10: "".to_string(),
                                                unknown11: "".to_string(),
                                                rating: house.rating,
                                                total_votes: house.total_votes,
                                                is_published: override_is_published
                                                    .unwrap_or(house.is_published),
                                                is_rateable: house.is_rateable,
                                                unknown16: 0,
                                                unknown17: 0,
                                            },
                                        },
                                    })]
                                })
                                .unwrap_or_default();
                            Ok::<Vec<Vec<u8>>, ProcessPacketError>(result)
                        },
                    })?;
                Ok(vec![Broadcast::Single(sender, packets)])
            },
        })
}

fn build_all_house_list(game_server: &GameServer) -> Vec<HouseDescription> {
    let Some(repos) = game_server.player_repositories() else {
        return Vec::new();
    };

    let all_houses =
        crate::DB_RUNTIME.block_on(async { repos.houses.get_all().await.unwrap_or_default() });

    let templates = game_server.read_zone_templates();
    all_houses
        .into_iter()
        .filter_map(|house| {
            let template_guid = house.zone_template_guid as u8;
            let template = templates.get(&template_guid)?;
            let owner_full = house.player_guid;
            let owner_short =
                crate::game_server::handlers::unique_guid::shorten_player_guid(owner_full).ok()?;
            let owner_name = crate::DB_RUNTIME.block_on(async {
                repos
                    .player
                    .get_by_guid(owner_full)
                    .await
                    .ok()
                    .flatten()
                    .map(|p| format!("{} {}", p.first_name, p.last_name))
                    .unwrap_or_else(|| format!("Player {}", owner_short))
            });
            Some(HouseDescription {
                owner_guid: owner_full,
                house_guid: zone_instance_guid(owner_short, template_guid),
                house_name: template.template_name,
                player_given_name: house.custom_name.unwrap_or_default(),
                owner_name,
                icon_id: template.template_icon,
                unknown5: true,
                fixture_count: 0,
                unknown7: 0,
                furniture_score: house.furniture_score.max(0) as u32,
                is_locked: house.is_locked,
                unknown10: String::new(),
                unknown11: String::new(),
                rating: house.rating,
                total_votes: house.total_votes.max(0) as u32,
                is_published: true,
                is_rateable: house.is_rateable,
                unknown16: 0,
                unknown17: 0,
            })
        })
        .collect()
}

fn build_player_house_list(
    game_server: &GameServer,
    owner_full_guid: u64,
) -> Vec<HouseDescription> {
    let Ok(owner_short) =
        crate::game_server::handlers::unique_guid::shorten_player_guid(owner_full_guid)
    else {
        return Vec::new();
    };

    let Some(repos) = game_server.player_repositories() else {
        return Vec::new();
    };

    let (houses, owner_name) = crate::DB_RUNTIME.block_on(async {
        let houses = repos
            .houses
            .get_by_player_guid(owner_full_guid)
            .await
            .unwrap_or_default();
        let owner_name = repos
            .player
            .get_by_guid(owner_full_guid)
            .await
            .ok()
            .flatten()
            .map(|p| format!("{} {}", p.first_name, p.last_name))
            .unwrap_or_else(|| format!("Player {}", owner_short));
        (houses, owner_name)
    });

    let templates = game_server.read_zone_templates();
    houses
        .into_iter()
        .filter_map(|house| {
            let template_guid = house.zone_template_guid as u8;
            let template = templates.get(&template_guid)?;
            Some(HouseDescription {
                owner_guid: owner_full_guid,
                house_guid: zone_instance_guid(owner_short, template_guid),
                house_name: template.template_name,
                player_given_name: house.custom_name.clone().unwrap_or_default(),
                owner_name: owner_name.clone(),
                icon_id: template.template_icon,
                unknown5: true,
                fixture_count: 0,
                unknown7: 0,
                furniture_score: house.furniture_score.max(0) as u32,
                is_locked: house.is_locked,
                unknown10: String::new(),
                unknown11: String::new(),
                rating: house.rating,
                total_votes: house.total_votes.max(0) as u32,
                is_published: house.is_published,
                is_rateable: house.is_rateable,
                unknown16: 0,
                unknown17: 0,
            })
        })
        .collect()
}

fn build_areas_for_template(template_guid: u8) -> Vec<BuildArea> {
    match template_guid {
        112 => vec![BuildArea {
            min: Pos {
                x: 384.0,
                y: -1.0,
                z: 425.0,
                w: 0.0,
            },
            max: Pos {
                x: 512.0,
                y: 120.0,
                z: 553.0,
                w: 0.0,
            },
        }],

        _ => vec![BuildArea {
            min: Pos {
                x: 384.0,
                y: -1.0,
                z: 448.0,
                w: 0.0,
            },
            max: Pos {
                x: 512.0,
                y: 100.0,
                z: 512.0,
                w: 0.0,
            },
        }],
    }
}

pub fn lookup_house(
    game_server: &GameServer,
    sender: u32,
    house_guid: u64,
) -> Result<House, ProcessPacketError> {
    let owner_short = shorten_zone_index(house_guid);
    let template_guid = zone_template_guid(house_guid);
    let owner_full_guid = player_guid(owner_short);

    let (row, owner_name_opt) = match game_server.player_repositories() {
        Some(repos) => crate::DB_RUNTIME.block_on(async {
            let mut row = repos
                .houses
                .get(owner_full_guid, template_guid as i32)
                .await
                .ok()
                .flatten();

            if row.is_none() {
                if let Ok(true) = repos
                    .houses
                    .create_if_absent(owner_full_guid, template_guid as i32, None)
                    .await
                {
                    info!(
                        "[HOUSING] auto-created PlayerHouses row for player {} template {}",
                        owner_short, template_guid
                    );
                    row = repos
                        .houses
                        .get(owner_full_guid, template_guid as i32)
                        .await
                        .ok()
                        .flatten();
                }
            }
            let name = repos
                .player
                .get_by_guid(owner_full_guid)
                .await
                .ok()
                .flatten()
                .map(|p| format!("{} {}", p.first_name, p.last_name));
            (row, name)
        }),
        None => (None, None),
    };

    let owner_name = owner_name_opt.unwrap_or_else(|| format!("Player {}", owner_short));

    let (custom_name, rating, total_votes, is_locked, is_published, is_rateable) = match &row {
        Some(r) => (
            r.custom_name.clone().unwrap_or_default(),
            r.rating,
            r.total_votes.max(0) as u32,
            r.is_locked,
            r.is_published,
            r.is_rateable,
        ),
        None => (String::new(), 0.0, 0, false, false, true),
    };

    let mut fixtures = Vec::new();
    let mut fixture_guids = Vec::new();
    if let Some(repos) = game_server.player_repositories() {
        let placed = crate::DB_RUNTIME.block_on(async {
            repos
                .house_fixtures
                .get_placed_by_instance(house_guid)
                .await
                .unwrap_or_default()
        });

        let existing_by_db: HashMap<i32, u64> = {
            let guard = PLACEMENTS.lock().unwrap();
            guard
                .iter()
                .filter(|(_, p)| p.instance_guid == house_guid)
                .filter_map(|(guid, p)| p.db_id.map(|id| (id, *guid)))
                .collect()
        };

        let mut registry = PLACEMENTS.lock().unwrap();
        registry.retain(|_, p| p.instance_guid != house_guid);
        for (index, row) in placed.iter().enumerate() {
            let item_def_id = row.fixture_guid;
            let model_id = model_id_for_item(item_def_id);
            let pos = Pos {
                x: row.pos_x.unwrap_or(0.0),
                y: row.pos_y.unwrap_or(0.0),
                z: row.pos_z.unwrap_or(0.0),
                w: 1.0,
            };
            let rot = Pos {
                x: row.rot_x.unwrap_or(0.0),
                y: row.rot.unwrap_or(0.0),
                z: row.rot_z.unwrap_or(0.0),
                w: row.rot_w.unwrap_or(0.0),
            };
            fixtures.push(PreviousFixture {
                pos,
                rot,
                scale: row.scale.filter(|s| *s > 0.0).unwrap_or(1.0),
                item_def_id,
                model_id,
                texture_alias: "".to_string(),
            });

            let fixture_guid = existing_by_db
                .get(&row.id)
                .copied()
                .unwrap_or_else(|| npc_guid(FIXTURE_DISCRIMINANT, house_guid, index as u16));
            fixture_guids.push(fixture_guid);
            registry.insert(
                fixture_guid,
                Placement {
                    item_def_id,
                    instance_guid: house_guid,
                    owner: owner_short,
                    db_id: Some(row.id),
                    placed: true,
                },
            );
        }
    }

    debug!(
        "Loading house {} (owner {}, template {}, {} fixtures) for player {}",
        house_guid,
        owner_short,
        template_guid,
        fixtures.len(),
        sender
    );

    Ok(House {
        owner: owner_short,
        owner_name,
        custom_name,
        rating,
        total_votes,
        fixtures,
        fixture_guids,
        build_areas: build_areas_for_template(template_guid),
        is_locked,
        is_published,
        is_rateable,
    })
}

#[allow(dead_code)]
fn lookup_house_legacy(sender: u32, house_guid: u64) -> Result<House, ProcessPacketError> {
    debug!("Found test house {}", house_guid);
    Ok(House {
        owner: sender,
        owner_name: "BLASTER NICESHOt".to_string(),
        custom_name: "Blaster's Test Lot".to_string(),
        rating: 3.5,
        total_votes: 100,
        fixtures: vec![
            PreviousFixture {
                pos: Pos {
                    x: 495.0,
                    y: 0.0,
                    z: 481.5,
                    w: 1.0,
                },
                rot: Pos {
                    x: 0.0,
                    y: 0.0,
                    z: 0.0,
                    w: 0.0,
                },
                scale: 1.0,
                item_def_id: 6,
                model_id: 1417,
                texture_alias: "".to_string(),
            },
            PreviousFixture {
                pos: Pos {
                    x: 495.0,
                    y: 0.0,
                    z: 483.5,
                    w: 1.0,
                },
                rot: Pos {
                    x: 0.0,
                    y: 0.0,
                    z: 0.0,
                    w: 0.0,
                },
                scale: 1.0,
                item_def_id: 7,
                model_id: 1419,
                texture_alias: "".to_string(),
            },
            PreviousFixture {
                pos: Pos {
                    x: 495.0,
                    y: 0.0,
                    z: 485.5,
                    w: 1.0,
                },
                rot: Pos {
                    x: 0.0,
                    y: 0.0,
                    z: 0.0,
                    w: 0.0,
                },
                scale: 1.0,
                item_def_id: 7,
                model_id: 1419,
                texture_alias: "".to_string(),
            },
            PreviousFixture {
                pos: Pos {
                    x: 495.0,
                    y: 0.0,
                    z: 487.5,
                    w: 1.0,
                },
                rot: Pos {
                    x: 0.0,
                    y: 0.0,
                    z: 0.0,
                    w: 0.0,
                },
                scale: 1.0,
                item_def_id: 8,
                model_id: 1420,
                texture_alias: "".to_string(),
            },
            PreviousFixture {
                pos: Pos {
                    x: 495.0,
                    y: 0.0,
                    z: 475.5,
                    w: 1.0,
                },
                rot: Pos {
                    x: 0.0,
                    y: 0.0,
                    z: 0.0,
                    w: 0.0,
                },
                scale: 1.0,
                item_def_id: 9,
                model_id: 1418,
                texture_alias: "".to_string(),
            },
            PreviousFixture {
                pos: Pos {
                    x: 495.0,
                    y: 0.5,
                    z: 475.5,
                    w: 1.0,
                },
                rot: Pos {
                    x: 0.0,
                    y: 0.0,
                    z: 0.0,
                    w: 0.0,
                },
                scale: 1.0,
                item_def_id: 9,
                model_id: 1418,
                texture_alias: "".to_string(),
            },
            PreviousFixture {
                pos: Pos {
                    x: 495.0,
                    y: 1.0,
                    z: 475.5,
                    w: 1.0,
                },
                rot: Pos {
                    x: 0.0,
                    y: 0.0,
                    z: 0.0,
                    w: 0.0,
                },
                scale: 1.0,
                item_def_id: 9,
                model_id: 1418,
                texture_alias: "".to_string(),
            },
            PreviousFixture {
                pos: Pos {
                    x: 495.0,
                    y: 1.5,
                    z: 475.5,
                    w: 1.0,
                },
                rot: Pos {
                    x: 0.0,
                    y: 0.0,
                    z: 0.0,
                    w: 0.0,
                },
                scale: 1.0,
                item_def_id: 9,
                model_id: 1418,
                texture_alias: "".to_string(),
            },
            PreviousFixture {
                pos: Pos {
                    x: 490.0,
                    y: 0.0,
                    z: 475.5,
                    w: 1.0,
                },
                rot: Pos {
                    x: 0.0,
                    y: 0.0,
                    z: 0.0,
                    w: 0.0,
                },
                scale: 1.0,
                item_def_id: 10,
                model_id: 1416,
                texture_alias: "".to_string(),
            },
            PreviousFixture {
                pos: Pos {
                    x: 490.0,
                    y: 0.5,
                    z: 475.5,
                    w: 1.0,
                },
                rot: Pos {
                    x: 0.0,
                    y: 0.0,
                    z: 0.0,
                    w: 0.0,
                },
                scale: 1.0,
                item_def_id: 10,
                model_id: 1416,
                texture_alias: "".to_string(),
            },
            PreviousFixture {
                pos: Pos {
                    x: 490.0,
                    y: 1.0,
                    z: 475.5,
                    w: 1.0,
                },
                rot: Pos {
                    x: 0.0,
                    y: 0.0,
                    z: 0.0,
                    w: 0.0,
                },
                scale: 1.0,
                item_def_id: 10,
                model_id: 1416,
                texture_alias: "".to_string(),
            },
            PreviousFixture {
                pos: Pos {
                    x: 490.0,
                    y: 1.5,
                    z: 475.5,
                    w: 1.0,
                },
                rot: Pos {
                    x: 0.0,
                    y: 0.0,
                    z: 0.0,
                    w: 0.0,
                },
                scale: 1.0,
                item_def_id: 10,
                model_id: 1416,
                texture_alias: "".to_string(),
            },
        ],
        fixture_guids: vec![],
        build_areas: vec![BuildArea {
            min: Pos {
                x: 384.0,
                y: -1.0,
                z: 448.0,
                w: 0.0,
            },
            max: Pos {
                x: 512.0,
                y: 100.0,
                z: 512.0,
                w: 0.0,
            },
        }],
        is_locked: false,
        is_published: false,
        is_rateable: false,
    })
}

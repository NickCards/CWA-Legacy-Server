use std::io::Cursor;

use byteorder::{LittleEndian, ReadBytesExt};
use packet_serialize::{DeserializePacket, LengthlessVec};

use crate::{
    database::repositories::{
        MarketplaceBillboardRow, MarketplaceCategoryGroupRow, MarketplaceCategoryRow,
        MarketplaceItemGroupRow,
    },
    debug,
    game_server::{
        packets::{
            purchase::{
                Billboard, BillboardPanel, Billboards, BillboardsData, EnableMarketplace,
                LocaleRequest, PurchaseOpCode, StoreCategories, StoreCategory, StoreCategoryGroup,
                StoreCategoryGroups, StoreItemGroup, StoreItemGroupItem, StoreItemGroups,
            },
            tunnel::TunneledPacket,
            GamePacket,
        },
        Broadcast, GameServer, ProcessPacketError, ProcessPacketErrorType,
    },
    info,
};

pub fn process_purchase_packet(
    game_server: &GameServer,
    cursor: &mut Cursor<&[u8]>,
    sender: u32,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    let raw_sub_op = cursor.read_u16::<LittleEndian>()?;
    let remaining = cursor.get_ref().len() - cursor.position() as usize;
    debug!(
        "[STORE/PURCHASE]  sub-op=0x{:02x} ({}) from sender {} ({} payload bytes)",
        raw_sub_op, raw_sub_op, sender, remaining
    );

    let Ok(op) = PurchaseOpCode::from_request_wire(raw_sub_op) else {
        return Err(ProcessPacketError::new(
            ProcessPacketErrorType::UnknownOpCode,
            format!(
                "Unknown Purchase request sub-opcode: 0x{:02x} ({}) from sender {}",
                raw_sub_op, raw_sub_op, sender
            ),
        ));
    };

    if !op.is_request() {
        debug!(
            "[STORE/PURCHASE]  sub-op 0x{:02x} ({:?}) is a response, not a request - ignoring",
            raw_sub_op, op
        );
        return Ok(Vec::new());
    }

    match op {
        PurchaseOpCode::EnableMarketplaceRequest => process_enable_marketplace(game_server, sender),
        PurchaseOpCode::StoreCategoriesRequest => {
            process_store_categories(game_server, cursor, sender)
        }
        PurchaseOpCode::UnknownRequest13 => process_unknown_13(sender),
        PurchaseOpCode::StoreCategoryGroupsRequest => {
            process_store_category_groups(game_server, cursor, sender)
        }
        PurchaseOpCode::StoreItemGroupsRequest => {
            process_store_item_groups(game_server, cursor, sender)
        }

        PurchaseOpCode::EnableMarketplace
        | PurchaseOpCode::StoreCategories
        | PurchaseOpCode::StoreItemGroups
        | PurchaseOpCode::Billboards
        | PurchaseOpCode::StoreCategoryGroups => Ok(Vec::new()),
    }
}

fn process_enable_marketplace(
    _game_server: &GameServer,
    sender: u32,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    debug!(
        "[STORE/PURCHASE]  Replying EnableMarketplace(true) to sender {}",
        sender
    );
    Ok(vec![Broadcast::Single(
        sender,
        vec![GamePacket::serialize(&TunneledPacket {
            unknown1: true,
            inner: EnableMarketplace { enabled: true },
        })],
    )])
}

fn process_store_categories(
    game_server: &GameServer,
    cursor: &mut Cursor<&[u8]>,
    sender: u32,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    let locale = read_optional_locale(cursor);
    let rows = game_server.marketplace_store_categories();
    debug!(
        "[STORE/PURCHASE]  StoreCategories({} rows, locale={:?}) -> sender {}",
        rows.len(),
        locale,
        sender
    );
    Ok(vec![Broadcast::Single(
        sender,
        vec![GamePacket::serialize(&TunneledPacket {
            unknown1: true,
            inner: build_store_categories(rows),
        })],
    )])
}

fn process_unknown_13(sender: u32) -> Result<Vec<Broadcast>, ProcessPacketError> {
    debug!(
        "[STORE/PURCHASE]  sub-op 0x13 from sender {} - logged, no reply",
        sender
    );
    Ok(Vec::new())
}

fn process_store_category_groups(
    game_server: &GameServer,
    cursor: &mut Cursor<&[u8]>,
    sender: u32,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    let locale = read_optional_locale(cursor);
    let rows = game_server.marketplace_store_category_groups();
    debug!(
        "[STORE/PURCHASE]  StoreCategoryGroups({} rows, locale={:?}) -> sender {}",
        rows.len(),
        locale,
        sender
    );
    Ok(vec![Broadcast::Single(
        sender,
        vec![GamePacket::serialize(&TunneledPacket {
            unknown1: true,
            inner: build_store_category_groups(rows),
        })],
    )])
}

fn process_store_item_groups(
    game_server: &GameServer,
    cursor: &mut Cursor<&[u8]>,
    sender: u32,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    let locale = read_optional_locale(cursor);
    let rows = game_server.marketplace_item_groups_db();
    debug!(
        "[STORE/PURCHASE]  StoreItemGroups({} rows, locale={:?}) -> sender {}",
        rows.len(),
        locale,
        sender
    );
    Ok(vec![Broadcast::Single(
        sender,
        vec![GamePacket::serialize(&TunneledPacket {
            unknown1: true,
            inner: build_store_item_groups(rows),
        })],
    )])
}

pub fn build_store_categories(rows: &[MarketplaceCategoryRow]) -> StoreCategories {
    StoreCategories {
        categories: rows
            .iter()
            .filter(|r| r.visible)

            .map(|row| StoreCategory {
                guid: row.category_guid as u32,
                unknown1: if row.category_guid == 91 { 91 } else { row.unknown1 },
                unknown2: if row.category_guid == 91 { row.name_id } else { row.unknown2 },
                unknown3: if row.category_guid == 91 { row.icon_set_id } else { row.unknown3 },
                unknown4: if row.category_guid == 91 { 0 } else { row.unknown4 },
                unknown5: if row.category_guid == 91 { 0 } else { row.unknown5 },
            })
            .collect(),
    }
}

pub fn build_store_category_groups(rows: &[MarketplaceCategoryGroupRow]) -> StoreCategoryGroups {
    StoreCategoryGroups {
        groups: rows
            .iter()
            .map(|row| StoreCategoryGroup {
                guid: row.group_guid as u32,
                unknown1: row.unknown1,
                unknown2: row.member_guids.clone(),
            })
            .collect(),
    }
}

pub fn build_store_item_groups(rows: &[MarketplaceItemGroupRow]) -> StoreItemGroups {
    StoreItemGroups {
        groups: rows
            .iter()
            .map(|row| StoreItemGroup {
                guid: row.group_guid as u32,
                name_id: row.name_id,
                image_set_id: row.icon_set_id,
                tint_id: 0,
                is_exclusive: false,
                items: row
                    .members
                    .iter()
                    .map(|m| StoreItemGroupItem {
                        guid: m.item_guid,
                        unknown: m.quantity,
                        unknown2: 0,
                    })
                    .collect(),
            })
            .collect(),
    }
}

pub fn build_billboards(rows: &[MarketplaceBillboardRow]) -> Billboards {
    Billboards {
        data: BillboardsData {
            billboards: LengthlessVec(
                rows.iter()
                    .map(|row| Billboard {
                        unknown1: row.unknown1,
                        unknown2: row.unknown2,
                        panels: row
                            .panels
                            .iter()
                            .map(|panel| BillboardPanel {
                                unknown1: panel.unknown1,
                                unknown2: panel.unknown2,
                                unknown3: panel.unknown3,
                                members_only: panel.members_only,
                                unknown4: panel.unknown4,
                                unknown5: panel.unknown5,
                                unknown6: panel.unknown6,
                                unknown7: panel.unknown7,
                                swf_name: panel.swf_name.clone(),
                            })
                            .collect(),
                    })
                    .collect(),
            ),
        },
    }
}

fn read_optional_locale(cursor: &mut Cursor<&[u8]>) -> Option<String> {
    let remaining = cursor.get_ref().len() - cursor.position() as usize;
    if remaining < 4 {
        return None;
    }
    LocaleRequest::deserialize(cursor).ok().map(|r| r.locale)
}

#[cfg(test)]
mod card_assault_category_tests {
    use super::*;
    use packet_serialize::SerializePacket;

    #[test]
    fn hot_items_zero_default_row_cannot_create_native_root_cycle() {
        let row = MarketplaceCategoryRow {
            category_guid: 91, name_id: 4433, icon_set_id: 5393,
            sort_order: 5, visible: true,
            unknown1: 0, unknown2: 0, unknown3: 0, unknown4: 0, unknown5: 0,
        };
        let packet = build_store_categories(&[row]);
        let mut bytes = Vec::new();
        packet.categories[0].serialize(&mut bytes);

        let words: Vec<u32> = bytes.chunks_exact(4)
            .map(|b| u32::from_le_bytes(b.try_into().unwrap())).collect();
        assert_eq!(words, [91, 91, 4433, 5393, 0, 0]);
        assert_ne!(words[1], words[5]);
        assert_eq!(bytes.len(), 24);
    }
}

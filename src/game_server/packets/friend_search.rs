use packet_serialize::{DeserializePacket, DeserializePacketError, SerializePacket};
use std::io::{Cursor, Read};

#[derive(Debug, Clone)]
pub struct FriendSearchPacket {
    pub searcher_guid: u32,
    pub unknown1: u32,
    pub unknown2: u32,
    pub search_count: u32,
    pub display_name1: String,
    pub display_name2: String,
    pub search_term1: String,
    pub search_term2: String,
    pub unknown3: u32,
    pub unknown4: u64,
    pub unknown5: u32,
    pub unknown6: u32,
}

impl DeserializePacket for FriendSearchPacket {
    fn deserialize(cursor: &mut Cursor<&[u8]>) -> Result<Self, DeserializePacketError> {
        let searcher_guid = u32::deserialize(cursor)?;
        let unknown1 = u32::deserialize(cursor)?;
        let unknown2 = u32::deserialize(cursor)?;
        let search_count = u32::deserialize(cursor)?;

        let name1_len = u32::deserialize(cursor)? as usize;
        let mut name1_bytes = vec![0u8; name1_len];
        cursor.read_exact(&mut name1_bytes)?;
        let display_name1 = String::from_utf8_lossy(&name1_bytes).to_string();

        let name2_len = u32::deserialize(cursor)? as usize;
        let mut name2_bytes = vec![0u8; name2_len];
        cursor.read_exact(&mut name2_bytes)?;
        let display_name2 = String::from_utf8_lossy(&name2_bytes).to_string();

        let term1_len = u32::deserialize(cursor)? as usize;
        let mut term1_bytes = vec![0u8; term1_len];
        cursor.read_exact(&mut term1_bytes)?;
        let search_term1 = String::from_utf8_lossy(&term1_bytes).to_string();

        let term2_len = u32::deserialize(cursor)? as usize;
        let mut term2_bytes = vec![0u8; term2_len];
        cursor.read_exact(&mut term2_bytes)?;
        let search_term2 = String::from_utf8_lossy(&term2_bytes).to_string();

        let unknown3 = u32::deserialize(cursor)?;
        let unknown4 = u64::deserialize(cursor)?;
        let unknown5 = u32::deserialize(cursor)?;
        let unknown6 = u32::deserialize(cursor)?;

        Ok(Self {
            searcher_guid,
            unknown1,
            unknown2,
            search_count,
            display_name1,
            display_name2,
            search_term1,
            search_term2,
            unknown3,
            unknown4,
            unknown5,
            unknown6,
        })
    }
}

#[derive(Debug, Clone)]
pub struct FriendSearchResponse {
    pub status: u32,
    pub results: Vec<FriendSearchResult>,
}

impl SerializePacket for FriendSearchResponse {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        buffer.extend_from_slice(&0xc0u16.to_le_bytes());

        buffer.extend_from_slice(&0x02u32.to_le_bytes());

        buffer.extend_from_slice(&self.status.to_le_bytes());

        buffer.extend_from_slice(&(self.results.len() as u32).to_le_bytes());

        for result in &self.results {
            result.serialize(buffer);
        }
    }
}

#[derive(Debug, Clone)]
pub struct FriendSearchResult {
    pub player_guid: u32,
    pub player_name: String,
    pub online_status: u8,
    pub level: u16,
    pub location: String,
    pub can_add: bool,
}

impl SerializePacket for FriendSearchResult {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        buffer.extend_from_slice(&self.player_guid.to_le_bytes());

        let name_bytes = self.player_name.as_bytes();
        buffer.extend_from_slice(&(name_bytes.len() as u32).to_le_bytes());
        buffer.extend_from_slice(name_bytes);

        buffer.push(self.online_status);
        buffer.extend_from_slice(&self.level.to_le_bytes());

        let loc_bytes = self.location.as_bytes();
        buffer.extend_from_slice(&(loc_bytes.len() as u32).to_le_bytes());
        buffer.extend_from_slice(loc_bytes);

        buffer.push(if self.can_add { 1 } else { 0 });
    }
}

pub fn handle_friend_search(sender: u32, packet: &FriendSearchPacket) -> FriendSearchResponse {
    use crate::{debug, info};

    debug!(" FRIEND SEARCH REQUEST:");
    debug!("   - Searcher: {}", sender);
    debug!("   - Display Name 1: {}", packet.display_name1);
    debug!("   - Display Name 2: {}", packet.display_name2);
    debug!("   - Search Term 1: {}", packet.search_term1);
    debug!("   - Search Term 2: {}", packet.search_term2);
    debug!("   - Search Count: {}", packet.search_count);

    if packet.display_name1.contains("BLASTER NICESHOT")
        || packet.display_name2.contains("Blaster Niceshot")
        || packet.search_term1.contains("BLASTER")
        || packet.search_term2.contains("Blaster")
    {
        debug!(" Player searching for themselves!");

        FriendSearchResponse {
            status: 1,
            results: vec![FriendSearchResult {
                player_guid: sender,
                player_name: "BLASTER NICESHOT".to_string(),
                online_status: 1,
                level: 1,
                location: "Jedi Temple".to_string(),
                can_add: false,
            }],
        }
    } else {
        debug!("   - No matches found for search terms");

        FriendSearchResponse {
            status: 1,
            results: vec![],
        }
    }
}

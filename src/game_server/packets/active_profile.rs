use crate::game_server::packets::OpCode;
use crate::{debug, info};
use packet_serialize::SerializePacket;

#[derive(Debug, Clone)]
pub struct SetActiveProfileIdPacket {
    pub profile_id: u32,
    pub player_guid: u64,
    pub session_id: String,
}

impl SerializePacket for SetActiveProfileIdPacket {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        let start_size = buffer.len();

        OpCode::ActiveProfileId.serialize(buffer);

        self.profile_id.serialize(buffer);

        self.player_guid.serialize(buffer);

        let session_bytes = self.session_id.as_bytes();
        (session_bytes.len() as u16).serialize(buffer);
        buffer.extend_from_slice(session_bytes);

        let packet_size = buffer.len() - start_size;

        debug!("ACTIVE PROFILE DEBUG:");
        debug!("   - Establishing Active Profile ID: {}", self.profile_id);
        debug!("   - Player GUID: {}", self.player_guid);
        debug!("   - Session ID: {}", self.session_id);
        debug!("   - OpCode: 0xa0 (ActiveProfileId)");
        debug!("   - Packet size: {} bytes", packet_size);
        debug!("   - Buffer total size after: {} bytes", buffer.len());
    }
}

#[derive(Debug, Clone)]
pub struct ActiveProfileIdResponsePacket {
    pub profile_id: u32,
    pub is_valid: bool,
}

impl SerializePacket for ActiveProfileIdResponsePacket {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        OpCode::ActiveProfileId.serialize(buffer);

        1u16.serialize(buffer);

        self.profile_id.serialize(buffer);

        (if self.is_valid { 1u8 } else { 0u8 }).serialize(buffer);

        debug!(
            "[ACTIVE_PROFILE] ActiveProfileIdResponsePacket: Profile ID={}, Valid={}",
            self.profile_id, self.is_valid
        );
    }
}

pub struct ActiveProfileHandler;

impl ActiveProfileHandler {
    pub fn establish_active_profile_id(
        player_guid: u64,
        session_id: &str,
    ) -> SetActiveProfileIdPacket {
        let profile_id = (player_guid & 0xFFFFFFFF) as u32;

        debug!(
            "[ACTIVE_PROFILE] Establishing Active Profile ID {} for player GUID {}",
            profile_id, player_guid
        );

        SetActiveProfileIdPacket {
            profile_id,
            player_guid,
            session_id: session_id.to_string(),
        }
    }

    pub fn respond_to_profile_id_query(profile_id: u32) -> ActiveProfileIdResponsePacket {
        ActiveProfileIdResponsePacket {
            profile_id,
            is_valid: true,
        }
    }

    pub fn get_profile_id_from_guid(player_guid: u64) -> u32 {
        (player_guid & 0xFFFFFFFF) as u32
    }
}

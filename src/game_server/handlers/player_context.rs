use crate::game_server::GameServer;
use crate::{debug, info};
use packet_serialize::SerializePacket;

pub struct PlayerContextHandler;

#[derive(Debug, Clone)]
pub struct SetCurrentPlayerPacket {
    pub player_id: u32,
    pub player_guid: u64,
    pub player_name: String,
    pub session_id: String,
}

impl SerializePacket for SetCurrentPlayerPacket {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        buffer.extend_from_slice(&0xa0u16.to_le_bytes());

        buffer.extend_from_slice(&self.player_id.to_le_bytes());
        buffer.extend_from_slice(&self.player_guid.to_le_bytes());

        let name_bytes = self.player_name.as_bytes();
        buffer.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        buffer.extend_from_slice(name_bytes);

        let session_bytes = self.session_id.as_bytes();
        buffer.extend_from_slice(&(session_bytes.len() as u16).to_le_bytes());
        buffer.extend_from_slice(session_bytes);

        debug!(
            "[PLAYER_CONTEXT]  SetCurrentPlayerPacket serialized: ID={}, GUID={}, Name={}",
            self.player_id, self.player_guid, self.player_name
        );
    }
}

#[derive(Debug, Clone)]
pub struct CurrentPlayerInfoPacket {
    pub data_source_name: String,
    pub player_id: u32,
    pub is_current_player: bool,
    pub session_context: String,
}

impl SerializePacket for CurrentPlayerInfoPacket {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        buffer.extend_from_slice(&0xa1u16.to_le_bytes());

        let ds_name_bytes = self.data_source_name.as_bytes();
        buffer.extend_from_slice(&(ds_name_bytes.len() as u16).to_le_bytes());
        buffer.extend_from_slice(ds_name_bytes);

        buffer.extend_from_slice(&self.player_id.to_le_bytes());
        buffer.push(if self.is_current_player { 1 } else { 0 });

        let context_bytes = self.session_context.as_bytes();
        buffer.extend_from_slice(&(context_bytes.len() as u16).to_le_bytes());
        buffer.extend_from_slice(context_bytes);

        debug!("[PLAYER_CONTEXT]  CurrentPlayerInfoPacket serialized: DataSource={}, ID={}, Current={}",
              self.data_source_name, self.player_id, self.is_current_player);
    }
}

impl PlayerContextHandler {
    pub fn send_login_player_context(
        _server: &GameServer,
        sender: u32,
        player_data: &crate::database::repositories::player::PlayerData,
        cas_session_id: &str,
    ) -> Vec<u8> {
        debug!(
            "[PLAYER_CONTEXT]  Establishing current player context for GUID {}",
            player_data.guid
        );
        let mut packets = Vec::new();

        let set_current_player = SetCurrentPlayerPacket {
            player_id: sender,
            player_guid: player_data.guid,
            player_name: format!("{} {}", player_data.first_name, player_data.last_name),
            session_id: cas_session_id.to_string(),
        };
        let mut context_buffer = Vec::new();
        set_current_player.serialize(&mut context_buffer);
        packets.extend(context_buffer);

        let current_player_info = CurrentPlayerInfoPacket {
            data_source_name: "BaseClient.CurrentPlayer".to_string(),
            player_id: sender,
            is_current_player: true,
            session_context: cas_session_id.to_string(),
        };
        let mut info_buffer = Vec::new();
        current_player_info.serialize(&mut info_buffer);
        packets.extend(info_buffer);

        debug!(
            "[PLAYER_CONTEXT]  Current player context established for GUID {} with player ID {}",
            player_data.guid, sender
        );

        packets
    }

    pub fn refresh_player_context(
        _server: &GameServer,
        sender: u32,
        cas_session_id: &str,
    ) -> Vec<u8> {
        debug!(
            "[PLAYER_CONTEXT]  Refreshing player context for ID {}",
            sender
        );
        let mut packets = Vec::new();

        let refresh_packet = CurrentPlayerInfoPacket {
            data_source_name: "BaseClient.CurrentPlayer".to_string(),
            player_id: sender,
            is_current_player: true,
            session_context: cas_session_id.to_string(),
        };
        let mut refresh_buffer = Vec::new();
        refresh_packet.serialize(&mut refresh_buffer);
        packets.extend(refresh_buffer);

        debug!(
            "[PLAYER_CONTEXT]  Player context refreshed for ID {}",
            sender
        );

        packets
    }

    pub fn get_player_id_from_guid(guid: u64) -> u32 {
        (guid & 0xFFFFFFFF) as u32
    }
}

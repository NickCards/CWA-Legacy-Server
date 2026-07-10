use crate::game_server::packets::OpCode;
use packet_serialize::SerializePacket;

#[derive(Debug, Clone)]
pub struct UIProfileStatePacket {
    pub player_id: u32,
    pub is_own_profile: bool,
    pub force_edit_mode: bool,
}

impl SerializePacket for UIProfileStatePacket {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        OpCode::Ui.serialize(buffer);

        0x10u16.serialize(buffer);

        self.player_id.serialize(buffer);

        (if self.is_own_profile { 1u8 } else { 0u8 }).serialize(buffer);
        (if self.force_edit_mode { 1u8 } else { 0u8 }).serialize(buffer);
    }
}

#[derive(Debug, Clone)]
pub struct ProfileWindowCommandPacket {
    pub command_type: u16,
    pub target_window: String,
    pub parameters: Vec<u32>,
}

impl SerializePacket for ProfileWindowCommandPacket {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        OpCode::Ui.serialize(buffer);

        0x11u16.serialize(buffer);

        self.command_type.serialize(buffer);

        let window_bytes = self.target_window.as_bytes();
        (window_bytes.len() as u16).serialize(buffer);
        buffer.extend_from_slice(window_bytes);

        (self.parameters.len() as u16).serialize(buffer);
        for param in &self.parameters {
            param.serialize(buffer);
        }
    }
}

#[derive(Debug, Clone)]
pub struct UIDirectCommandPacket {
    pub command: String,
    pub parameters: Vec<String>,
}

impl SerializePacket for UIDirectCommandPacket {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        OpCode::Ui.serialize(buffer);

        0x12u16.serialize(buffer);

        let cmd_bytes = self.command.as_bytes();
        (cmd_bytes.len() as u16).serialize(buffer);
        buffer.extend_from_slice(cmd_bytes);

        (self.parameters.len() as u16).serialize(buffer);
        for param in &self.parameters {
            let param_bytes = param.as_bytes();
            (param_bytes.len() as u16).serialize(buffer);
            buffer.extend_from_slice(param_bytes);
        }
    }
}

#[derive(Debug, Clone)]
pub struct LegacyProfileOwnershipPacket {
    pub player_id: u32,
}

impl SerializePacket for LegacyProfileOwnershipPacket {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        buffer.extend_from_slice(&0x51u16.to_le_bytes());

        buffer.extend_from_slice(&self.player_id.to_le_bytes());
    }
}

#[derive(Debug, Clone)]
pub struct PlayerGuidContextPacket {
    pub sender_id: u32,
    pub player_guid: u32,
    pub is_current_player: bool,
}

impl SerializePacket for PlayerGuidContextPacket {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        buffer.extend_from_slice(&0x95u16.to_le_bytes());

        buffer.extend_from_slice(&self.sender_id.to_le_bytes());
        buffer.extend_from_slice(&self.player_guid.to_le_bytes());
        buffer.push(if self.is_current_player { 1u8 } else { 0u8 });
    }
}

#[derive(Debug, Clone)]
pub struct MiniPlayerData {
    pub player_guid: u64,
    pub account_guid: u64,
}

impl SerializePacket for MiniPlayerData {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        buffer.extend_from_slice(&0x97u16.to_le_bytes());

        buffer.push(0x01u8);

        buffer.extend_from_slice(&self.account_guid.to_le_bytes());
        buffer.extend_from_slice(&self.player_guid.to_le_bytes());
    }
}

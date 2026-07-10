use crate::game_server::packets::OpCode;
use packet_serialize::{DeserializePacket, DeserializePacketError, SerializePacket};
use std::io::{Cursor, Read};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum FriendRequestSubOpcode {
    AddFriend = 0x0b,
    AcceptFriend = 0x0c,
    RejectFriend = 0x0d,
    RemoveFriend = 0x0e,
    Unknown(u8),
}

impl From<u8> for FriendRequestSubOpcode {
    fn from(value: u8) -> Self {
        match value {
            0x0b => FriendRequestSubOpcode::AddFriend,
            0x0c => FriendRequestSubOpcode::AcceptFriend,
            0x0d => FriendRequestSubOpcode::RejectFriend,
            0x0e => FriendRequestSubOpcode::RemoveFriend,
            other => FriendRequestSubOpcode::Unknown(other),
        }
    }
}

#[derive(Debug, Clone)]
pub struct FriendRequestPacket {
    pub sub_opcode: FriendRequestSubOpcode,
    pub target_name: String,
}

impl DeserializePacket for FriendRequestPacket {
    fn deserialize(cursor: &mut Cursor<&[u8]>) -> Result<Self, DeserializePacketError> {
        let sub_opcode_byte = u8::deserialize(cursor)?;
        let sub_opcode = FriendRequestSubOpcode::from(sub_opcode_byte);

        let name_len = u32::deserialize(cursor)? as usize;

        if name_len > 256 {
            crate::debug!("Friend request name length too long: {}", name_len);
            return Err(DeserializePacketError::UnknownDiscriminator);
        }

        let mut name_bytes = vec![0u8; name_len];
        cursor.read_exact(&mut name_bytes)?;
        let target_name = String::from_utf8_lossy(&name_bytes).to_string();

        Ok(Self {
            sub_opcode,
            target_name,
        })
    }
}

#[derive(Debug, Clone)]
pub struct FriendRequestResponse {
    pub sub_opcode: u8,
    pub status: u8,
    pub error_code: u16,
}

impl SerializePacket for FriendRequestResponse {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        OpCode::Friend.serialize(buffer);
        self.sub_opcode.serialize(buffer);
        self.status.serialize(buffer);
        self.error_code.serialize(buffer);
    }
}

#[derive(Debug, Clone, Copy)]
pub enum FriendRequestError {
    Success = 0,
    CannotAddSelf = 1,
    AlreadyFriends = 2,
    PlayerNotFound = 3,
    RequestPending = 4,
    Blocked = 5,
    DatabaseError = 6,
}

#[derive(Debug)]
pub struct FriendRequestResult {
    pub response: FriendRequestResponse,
    pub target_player_guid: Option<u64>,
    pub sender_name: String,
}

pub fn handle_friend_request(
    sender: u32,
    sender_name: &str,
    request: &FriendRequestPacket,
) -> FriendRequestResult {
    crate::debug!("═══════════════════════════════════════════════════════");
    crate::debug!("FRIEND REQUEST RECEIVED");
    crate::debug!("═══════════════════════════════════════════════════════");
    crate::debug!("From: {} (GUID: {})", sender_name, sender);
    crate::debug!("To: '{}'", request.target_name);
    crate::debug!("Sub-opcode: {:?}", request.sub_opcode);

    let sender_full_name = sender_name.to_string();
    if request.target_name.eq_ignore_ascii_case(&sender_full_name) {
        crate::debug!("Player trying to add themselves as friend!");

        return FriendRequestResult {
            response: FriendRequestResponse {
                sub_opcode: 0x0b,
                status: 1,
                error_code: FriendRequestError::CannotAddSelf as u16,
            },
            target_player_guid: None,
            sender_name: sender_full_name,
        };
    }

    crate::debug!("Valid friend request - needs player lookup");
    crate::debug!("═══════════════════════════════════════════════════════");

    FriendRequestResult {
        response: FriendRequestResponse {
            sub_opcode: 0x0b,
            status: 0,
            error_code: FriendRequestError::Success as u16,
        },
        target_player_guid: None,
        sender_name: sender_full_name,
    }
}

#[derive(Debug, Clone)]
pub struct FriendRequestNotification {
    pub from_player_guid: u64,
    pub from_player_name: String,
}

impl SerializePacket for FriendRequestNotification {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        OpCode::Friend.serialize(buffer);

        0x0cu8.serialize(buffer);

        self.from_player_guid.serialize(buffer);

        let name_bytes = self.from_player_name.as_bytes();
        (name_bytes.len() as u32).serialize(buffer);
        buffer.extend_from_slice(name_bytes);

        let packet_hex: Vec<String> = buffer.iter().map(|b| format!("{:02x}", b)).collect();
        crate::debug!(
            "FriendRequestNotification packet ({} bytes):",
            buffer.len()
        );
        crate::debug!("Hex: [{}]", packet_hex.join(", "));
        crate::debug!(
            "From: {} (GUID: {})",
            self.from_player_name,
            self.from_player_guid
        );
    }
}

#[derive(Debug, Clone)]
pub struct FriendRequestNotificationV2 {
    pub from_player_guid: u32,
    pub from_player_name: String,
    pub unknown_flag: u8,
}

impl SerializePacket for FriendRequestNotificationV2 {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        OpCode::Friend.serialize(buffer);

        0x01u8.serialize(buffer);

        self.from_player_guid.serialize(buffer);

        let name_bytes = self.from_player_name.as_bytes();
        (name_bytes.len() as u32).serialize(buffer);
        buffer.extend_from_slice(name_bytes);

        self.unknown_flag.serialize(buffer);

        let packet_hex: Vec<String> = buffer.iter().map(|b| format!("{:02x}", b)).collect();
        crate::debug!(
            "FriendRequestNotificationV2 packet ({} bytes):",
            buffer.len()
        );
        crate::debug!("Hex: [{}]", packet_hex.join(", "));
    }
}

#[derive(Debug, Clone)]
pub struct PendingFriendRequestDataSource {
    pub player_guid: u32,
    pub pending_count: u16,
    pub from_player_name: String,
    pub from_player_guid: u32,
}

impl SerializePacket for PendingFriendRequestDataSource {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        OpCode::Ui.serialize(buffer);

        let ds_name = "BaseClient.PendingFriendRequests";
        let name_bytes = ds_name.as_bytes();
        (name_bytes.len() as u16).serialize(buffer);
        buffer.extend_from_slice(name_bytes);

        self.player_guid.serialize(buffer);
        self.pending_count.serialize(buffer);

        if self.pending_count > 0 {
            self.from_player_guid.serialize(buffer);
            let from_name_bytes = self.from_player_name.as_bytes();
            (from_name_bytes.len() as u16).serialize(buffer);
            buffer.extend_from_slice(from_name_bytes);
        }

        let packet_hex: Vec<String> = buffer.iter().map(|b| format!("{:02x}", b)).collect();
        crate::debug!(
            "PendingFriendRequestDataSource packet ({} bytes):",
            buffer.len()
        );
        crate::debug!("Hex: [{}]", packet_hex.join(", "));
    }
}

#[derive(Debug, Clone)]
pub struct ChatFriendRequestNotification {
    pub sender_guid: u64,
    pub target_guid: u64,
}

impl SerializePacket for ChatFriendRequestNotification {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        use crate::game_server::packets::chat::{ActionBarTextColor, ChatOpCode};

        ChatOpCode::SendStringId.serialize(buffer);

        self.sender_guid.serialize(buffer);
        19924u32.serialize(buffer);
        false.serialize(buffer);
        false.serialize(buffer);
        false.serialize(buffer);
        ActionBarTextColor::White.serialize(buffer);
        self.target_guid.serialize(buffer);
        self.sender_guid.serialize(buffer);
        0u32.serialize(buffer);

        let packet_hex: Vec<String> = buffer.iter().map(|b| format!("{:02x}", b)).collect();
        crate::debug!(
            "ChatFriendRequestNotification packet ({} bytes):",
            buffer.len()
        );
        crate::debug!("Hex: [{}]", packet_hex.join(", "));
    }
}

#[derive(Debug, Clone)]
pub struct ProfileModeOverridePacket {
    pub player_guid: u32,
    pub force_edit_mode: bool,
}

impl SerializePacket for ProfileModeOverridePacket {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        buffer.extend_from_slice(&0x4bu16.to_le_bytes());

        self.player_guid.serialize(buffer);
        (if self.force_edit_mode { 1u8 } else { 0u8 }).serialize(buffer);

        crate::debug!("Sent ProfileModeOverride packet to force edit mode");
    }
}

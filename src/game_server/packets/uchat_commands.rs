use crate::game_server::packets::OpCode;
use packet_serialize::SerializePacket;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum UChatCommandType {
    SendUChatError = 0x1bd,
    SendUChatText = 0x1be,

    RequestAddFriend = 0x1e9,
    RequestAddFriendReciprocate = 0x1ea,
    RequestFriendConfirm = 0x1eb,
    RequestFriendStatus = 0x1ec,
    RequestIgnoreStatus = 0x1ed,
    RequestRemoveFriend = 0x1ee,
    RequestRemoveFriendReciprocate = 0x1ef,
    RequestSetFriendComment = 0x1f0,

    OnReceiveFriendConfirmReciprocateRequest = 0x1f1,
    OnReceiveFriendConfirmResponse = 0x1f2,
    OnReceiveFriendLogin = 0x1f3,
    OnReceiveFriendLogout = 0x1f4,
    OnReceiveFriendConfirmRequest = 0x1f6,

    RequestRemoveIgnore = 0x1fd,
    RequestFriendConfirmReciprocate = 0x1fe,

    Unknown(u16),
}

pub mod InternalCommandCode {
    pub const FRIEND_CONFIRM_RESPONSE: u8 = 0xC5;
    pub const FRIEND_LOGIN: u8 = 0xC6;
    pub const FRIEND_LOGOUT: u8 = 0xC7;
    pub const FRIEND_CONFIRM_RECIPROCATE: u8 = 0xC5;
}

impl From<u16> for UChatCommandType {
    fn from(value: u16) -> Self {
        match value {
            0x1bd => UChatCommandType::SendUChatError,
            0x1be => UChatCommandType::SendUChatText,
            0x1e9 => UChatCommandType::RequestAddFriend,
            0x1ea => UChatCommandType::RequestAddFriendReciprocate,
            0x1eb => UChatCommandType::RequestFriendConfirm,
            0x1ec => UChatCommandType::RequestFriendStatus,
            0x1ed => UChatCommandType::RequestIgnoreStatus,
            0x1ee => UChatCommandType::RequestRemoveFriend,
            0x1ef => UChatCommandType::RequestRemoveFriendReciprocate,
            0x1f0 => UChatCommandType::RequestSetFriendComment,
            0x1f1 => UChatCommandType::OnReceiveFriendConfirmReciprocateRequest,
            0x1f2 => UChatCommandType::OnReceiveFriendConfirmResponse,
            0x1f3 => UChatCommandType::OnReceiveFriendLogin,
            0x1f4 => UChatCommandType::OnReceiveFriendLogout,
            0x1f6 => UChatCommandType::OnReceiveFriendConfirmRequest,
            0x1fd => UChatCommandType::RequestRemoveIgnore,
            0x1fe => UChatCommandType::RequestFriendConfirmReciprocate,
            other => UChatCommandType::Unknown(other),
        }
    }
}

impl UChatCommandType {
    pub fn as_u16(&self) -> u16 {
        match self {
            UChatCommandType::SendUChatError => 0x1bd,
            UChatCommandType::SendUChatText => 0x1be,
            UChatCommandType::RequestAddFriend => 0x1e9,
            UChatCommandType::RequestAddFriendReciprocate => 0x1ea,
            UChatCommandType::RequestFriendConfirm => 0x1eb,
            UChatCommandType::RequestFriendStatus => 0x1ec,
            UChatCommandType::RequestIgnoreStatus => 0x1ed,
            UChatCommandType::RequestRemoveFriend => 0x1ee,
            UChatCommandType::RequestRemoveFriendReciprocate => 0x1ef,
            UChatCommandType::RequestSetFriendComment => 0x1f0,
            UChatCommandType::OnReceiveFriendConfirmReciprocateRequest => 0x1f1,
            UChatCommandType::OnReceiveFriendConfirmResponse => 0x1f2,
            UChatCommandType::OnReceiveFriendLogin => 0x1f3,
            UChatCommandType::OnReceiveFriendLogout => 0x1f4,
            UChatCommandType::OnReceiveFriendConfirmRequest => 0x1f6,
            UChatCommandType::RequestRemoveIgnore => 0x1fd,
            UChatCommandType::RequestFriendConfirmReciprocate => 0x1fe,
            UChatCommandType::Unknown(v) => *v,
        }
    }
}

#[derive(Debug, Clone)]
pub struct UChatFriendEntry {
    pub friend_guid: u64,
    pub friend_name: String,
    pub online_status: u8,
    pub location: String,
    pub friend_note: String,
}

#[derive(Debug, Clone)]
pub struct FriendStatusResponse {
    pub player_guid: u64,
    pub friends: Vec<UChatFriendEntry>,
}

impl SerializePacket for FriendStatusResponse {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        OpCode::Ui.serialize(buffer);

        0x24u16.serialize(buffer);

        (self.player_guid as u32).serialize(buffer);

        (self.friends.len() as u16).serialize(buffer);

        for friend in &self.friends {
            (friend.friend_guid as u32).serialize(buffer);

            let name_bytes = friend.friend_name.as_bytes();
            (name_bytes.len() as u16).serialize(buffer);
            buffer.extend_from_slice(name_bytes);

            friend.online_status.serialize(buffer);

            let loc_bytes = friend.location.as_bytes();
            (loc_bytes.len() as u16).serialize(buffer);
            buffer.extend_from_slice(loc_bytes);

            let note_bytes = friend.friend_note.as_bytes();
            (note_bytes.len() as u16).serialize(buffer);
            buffer.extend_from_slice(note_bytes);
        }
    }
}

#[derive(Debug, Clone)]
pub struct FriendLoginNotificationInternal {
    pub friend_guid: u64,
    pub friend_name: String,
    pub location: String,
}

impl FriendLoginNotificationInternal {
    pub fn serialize_internal(&self) -> Vec<u8> {
        let mut buffer = Vec::new();

        OpCode::TunneledClient.serialize(&mut buffer);

        1u8.serialize(&mut buffer);

        let len_pos = buffer.len();
        0u32.serialize(&mut buffer);

        let data_start = buffer.len();

        InternalCommandCode::FRIEND_LOGIN.serialize(&mut buffer);

        (self.friend_guid as u32).serialize(&mut buffer);

        let name_bytes = self.friend_name.as_bytes();
        (name_bytes.len() as u32).serialize(&mut buffer);
        buffer.extend_from_slice(name_bytes);

        let loc_bytes = self.location.as_bytes();
        (loc_bytes.len() as u32).serialize(&mut buffer);
        buffer.extend_from_slice(loc_bytes);

        let data_len = (buffer.len() - data_start) as u32;
        buffer[len_pos..len_pos + 4].copy_from_slice(&data_len.to_le_bytes());

        buffer
    }
}

impl SerializePacket for FriendLoginNotificationInternal {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        buffer.extend(self.serialize_internal());
    }
}

#[derive(Debug, Clone)]
pub struct FriendLogoutNotificationInternal {
    pub friend_guid: u64,
    pub friend_name: String,
}

impl FriendLogoutNotificationInternal {
    pub fn serialize_internal(&self) -> Vec<u8> {
        let mut buffer = Vec::new();

        OpCode::TunneledClient.serialize(&mut buffer);

        1u8.serialize(&mut buffer);

        let len_pos = buffer.len();
        0u32.serialize(&mut buffer);

        let data_start = buffer.len();

        InternalCommandCode::FRIEND_LOGOUT.serialize(&mut buffer);

        (self.friend_guid as u32).serialize(&mut buffer);

        let name_bytes = self.friend_name.as_bytes();
        (name_bytes.len() as u32).serialize(&mut buffer);
        buffer.extend_from_slice(name_bytes);

        let data_len = (buffer.len() - data_start) as u32;
        buffer[len_pos..len_pos + 4].copy_from_slice(&data_len.to_le_bytes());

        buffer
    }
}

impl SerializePacket for FriendLogoutNotificationInternal {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        buffer.extend(self.serialize_internal());
    }
}

pub struct RawUChatPacket {
    pub internal_command: u8,
    pub data: Vec<u8>,
}

impl RawUChatPacket {
    pub fn friend_login(friend_guid: u32, friend_name: &str, location: &str) -> Self {
        let mut data = Vec::new();

        let name_bytes = friend_name.as_bytes();
        (name_bytes.len() as u32).serialize(&mut data);
        data.extend_from_slice(name_bytes);

        let loc_bytes = location.as_bytes();
        (loc_bytes.len() as u32).serialize(&mut data);
        data.extend_from_slice(loc_bytes);

        friend_guid.serialize(&mut data);

        Self {
            internal_command: InternalCommandCode::FRIEND_LOGIN,
            data,
        }
    }

    pub fn friend_logout(friend_guid: u32, friend_name: &str) -> Self {
        let mut data = Vec::new();

        let name_bytes = friend_name.as_bytes();
        (name_bytes.len() as u32).serialize(&mut data);
        data.extend_from_slice(name_bytes);

        0u32.serialize(&mut data);

        friend_guid.serialize(&mut data);

        Self {
            internal_command: InternalCommandCode::FRIEND_LOGOUT,
            data,
        }
    }

    pub fn serialize_tunneled(&self) -> Vec<u8> {
        let mut buffer = Vec::new();

        OpCode::TunneledClient.serialize(&mut buffer);
        1u8.serialize(&mut buffer);

        let inner_len = 1 + self.data.len();
        (inner_len as u32).serialize(&mut buffer);

        self.internal_command.serialize(&mut buffer);
        buffer.extend(&self.data);

        buffer
    }

    pub fn serialize_ui(&self, sub_opcode: u16) -> Vec<u8> {
        let mut buffer = Vec::new();

        OpCode::Ui.serialize(&mut buffer);
        sub_opcode.serialize(&mut buffer);

        self.internal_command.serialize(&mut buffer);
        buffer.extend(&self.data);

        buffer
    }

    pub fn serialize_raw(&self) -> Vec<u8> {
        let mut buffer = Vec::new();
        self.internal_command.serialize(&mut buffer);
        buffer.extend(&self.data);

        buffer
    }
}

#[derive(Debug, Clone)]
pub struct FriendLoginNotification {
    pub friend_guid: u64,
    pub friend_name: String,
    pub location: String,
}

impl SerializePacket for FriendLoginNotification {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        OpCode::Ui.serialize(buffer);

        0x25u16.serialize(buffer);

        (self.friend_guid as u32).serialize(buffer);

        let name_bytes = self.friend_name.as_bytes();
        (name_bytes.len() as u16).serialize(buffer);
        buffer.extend_from_slice(name_bytes);

        let loc_bytes = self.location.as_bytes();
        (loc_bytes.len() as u16).serialize(buffer);
        buffer.extend_from_slice(loc_bytes);
    }
}

#[derive(Debug, Clone)]
pub struct FriendLogoutNotification {
    pub friend_guid: u64,
    pub friend_name: String,
}

impl SerializePacket for FriendLogoutNotification {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        OpCode::Ui.serialize(buffer);

        0x26u16.serialize(buffer);

        (self.friend_guid as u32).serialize(buffer);

        let name_bytes = self.friend_name.as_bytes();
        (name_bytes.len() as u16).serialize(buffer);
        buffer.extend_from_slice(name_bytes);
    }
}

#[derive(Debug, Clone)]
pub struct IncomingFriendRequestNotification {
    pub from_guid: u64,
    pub from_name: String,
    pub message: String,
}

impl SerializePacket for IncomingFriendRequestNotification {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        OpCode::Ui.serialize(buffer);
        0x27u16.serialize(buffer);

        (self.from_guid as u32).serialize(buffer);

        let name_bytes = self.from_name.as_bytes();
        (name_bytes.len() as u16).serialize(buffer);
        buffer.extend_from_slice(name_bytes);

        let msg_bytes = self.message.as_bytes();
        (msg_bytes.len() as u16).serialize(buffer);
        buffer.extend_from_slice(msg_bytes);
    }
}

#[derive(Debug, Clone)]
pub struct FriendAddedConfirmation {
    pub friend_guid: u64,
    pub friend_name: String,
    pub online_status: u8,
    pub location: String,
}

impl SerializePacket for FriendAddedConfirmation {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        OpCode::Ui.serialize(buffer);
        0x28u16.serialize(buffer);

        1u8.serialize(buffer);

        (self.friend_guid as u32).serialize(buffer);

        let name_bytes = self.friend_name.as_bytes();
        (name_bytes.len() as u16).serialize(buffer);
        buffer.extend_from_slice(name_bytes);

        self.online_status.serialize(buffer);

        let loc_bytes = self.location.as_bytes();
        (loc_bytes.len() as u16).serialize(buffer);
        buffer.extend_from_slice(loc_bytes);
    }
}

#[derive(Debug, Clone)]
pub struct FriendRemovedConfirmation {
    pub friend_guid: u64,
    pub friend_name: String,
}

impl SerializePacket for FriendRemovedConfirmation {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        OpCode::Ui.serialize(buffer);
        0x29u16.serialize(buffer);

        1u8.serialize(buffer);

        (self.friend_guid as u32).serialize(buffer);

        let name_bytes = self.friend_name.as_bytes();
        (name_bytes.len() as u16).serialize(buffer);
        buffer.extend_from_slice(name_bytes);
    }
}

#[derive(Debug, Clone)]
pub struct UChatError {
    pub error_code: u32,
    pub error_message: String,
}

impl SerializePacket for UChatError {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        OpCode::Ui.serialize(buffer);
        0x2au16.serialize(buffer);

        self.error_code.serialize(buffer);

        let msg_bytes = self.error_message.as_bytes();
        (msg_bytes.len() as u16).serialize(buffer);
        buffer.extend_from_slice(msg_bytes);
    }
}

#[derive(Debug, Clone, Copy)]
pub enum UChatErrorCode {
    UnknownError = 0,
    Timeout = 1,
    SrcAvatarDoesntExist = 2,
    DestAvatarDoesntExist = 3,
    AddressDoesntExist = 4,
    AddressNotRoom = 5,
    AddressNotAID = 6,
    Ignoring = 7,
    ServerIdentityEmpty = 8,
    RemoteServerDown = 9,
}

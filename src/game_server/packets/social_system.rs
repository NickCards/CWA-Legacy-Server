use crate::game_server::packets::OpCode;
use packet_serialize::SerializePacket;

#[derive(Debug, Clone)]
pub struct SocialSystemInitPacket {
    pub version: u16,
    pub features_enabled: u32,
}

impl SerializePacket for SocialSystemInitPacket {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        OpCode::Ui.serialize(buffer);
        0x20u16.serialize(buffer);
        self.version.serialize(buffer);
        self.features_enabled.serialize(buffer);
    }
}

#[derive(Debug, Clone)]
pub struct PlayerSocialIdentityPacket {
    pub player_guid: u32,
    pub display_name: String,
    pub social_id: u64,
    pub social_status: u8,
}

impl SerializePacket for PlayerSocialIdentityPacket {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        OpCode::Ui.serialize(buffer);
        0x21u16.serialize(buffer);
        self.player_guid.serialize(buffer);
        let name_bytes = self.display_name.as_bytes();
        (name_bytes.len() as u16).serialize(buffer);
        buffer.extend_from_slice(name_bytes);
        self.social_id.serialize(buffer);
        self.social_status.serialize(buffer);
    }
}

#[derive(Debug, Clone)]
pub struct FriendEntry {
    pub friend_guid: u32,
    pub friend_name: String,
    pub online_status: u8,
    pub location: String,
    pub world_id: u32,
    pub x_location: f32,
    pub z_location: f32,
}

impl Default for FriendEntry {
    fn default() -> Self {
        Self {
            friend_guid: 0,
            friend_name: String::new(),
            online_status: 0,
            location: "Offline".to_string(),
            world_id: 0,
            x_location: 0.0,
            z_location: 0.0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct AcquaintancesDataSource {
    pub acquaintances: Vec<FriendEntry>,
}

impl AcquaintancesDataSource {
    pub fn serialize_as_separate_packets(&self) -> Vec<Vec<u8>> {
        let mut packets = Vec::new();

        crate::debug!(
            " Creating {} AddAcquaintancePacket(s) (OpCode=0x48, sub-type=1)",
            self.acquaintances.len()
        );

        for friend in &self.acquaintances {
            let mut buffer = Vec::new();

            OpCode::Acquaintance.serialize(&mut buffer);
            1u8.serialize(&mut buffer);

            (friend.friend_guid as u64).serialize(&mut buffer);

            let name_bytes = friend.friend_name.as_bytes();
            (name_bytes.len() as u32).serialize(&mut buffer);
            buffer.extend_from_slice(name_bytes);

            1u32.serialize(&mut buffer);

            0u64.serialize(&mut buffer);

            friend.online_status.serialize(&mut buffer);

            crate::debug!(
                "    AddAcquaintancePacket: {} (guid={}, online={}) - {} bytes",
                friend.friend_name,
                friend.friend_guid,
                friend.online_status,
                buffer.len()
            );

            let hex_preview: Vec<String> = buffer
                .iter()
                .take(32)
                .map(|b| format!("{:02x}", b))
                .collect();
            crate::debug!("    Acquaintance hex: [{}]", hex_preview.join(" "));

            packets.push(buffer);
        }

        crate::debug!(
            " Created {} separate AddAcquaintancePacket(s)",
            packets.len()
        );

        packets
    }

    #[deprecated(
        note = "Use serialize_as_separate_packets instead - client expects individual packets"
    )]
    pub fn serialize(&self) -> Vec<u8> {
        self.serialize_as_separate_packets()
            .into_iter()
            .next()
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone)]
pub struct FriendsListDataSource {
    pub friends: Vec<FriendEntry>,
}

impl FriendsListDataSource {
    pub fn serialize_as_separate_packets(&self) -> Vec<Vec<u8>> {
        let mut packets = Vec::new();

        let friend_data_packet = self.serialize_friend_data_packet();
        packets.push(friend_data_packet);

        let acquaintance_packets = AcquaintancesDataSource {
            acquaintances: self.friends.clone(),
        }
        .serialize_as_separate_packets();
        packets.extend(acquaintance_packets);

        packets
    }

    fn serialize_friend_data_packet(&self) -> Vec<u8> {
        let mut buffer = Vec::new();

        OpCode::Friend.serialize(&mut buffer);
        1u8.serialize(&mut buffer);

        (self.friends.len() as u32).serialize(&mut buffer);

        for friend in &self.friends {
            0u32.serialize(&mut buffer);

            0u32.serialize(&mut buffer);

            0u32.serialize(&mut buffer);

            let name_parts: Vec<&str> = friend.friend_name.split_whitespace().collect();
            let first_name: &str = name_parts.first().copied().unwrap_or("");
            let last_name: String = if name_parts.len() > 1 {
                name_parts[1..].join(" ")
            } else {
                String::new()
            };

            let first_name_bytes = first_name.as_bytes();
            (first_name_bytes.len() as u32).serialize(&mut buffer);
            buffer.extend_from_slice(first_name_bytes);

            let last_name_bytes = last_name.as_bytes();
            (last_name_bytes.len() as u32).serialize(&mut buffer);
            buffer.extend_from_slice(last_name_bytes);

            (friend.friend_guid as u64).serialize(&mut buffer);

            friend.online_status.serialize(&mut buffer);

            0u64.serialize(&mut buffer);

            if friend.online_status == 1 {
                friend.world_id.serialize(&mut buffer);
                friend.world_id.serialize(&mut buffer);
                friend.world_id.serialize(&mut buffer);
                0u32.serialize(&mut buffer);

                0u8.serialize(&mut buffer);
                friend.x_location.serialize(&mut buffer);
                friend.z_location.serialize(&mut buffer);

                0u32.serialize(&mut buffer);
                0u8.serialize(&mut buffer);

                0u32.serialize(&mut buffer);
                0u8.serialize(&mut buffer);
                0u8.serialize(&mut buffer);

                0u64.serialize(&mut buffer);
            }
        }

        crate::debug!(
            " Created FriendData packet (OpCode=0x4a, sub-type=1) with {} friends, {} bytes",
            self.friends.len(),
            buffer.len()
        );

        let hex_preview: Vec<String> = buffer
            .iter()
            .take(32)
            .map(|b| format!("{:02x}", b))
            .collect();
        crate::debug!("    FriendData hex: [{}]", hex_preview.join(" "));

        buffer
    }
}

#[derive(Debug, Clone)]
pub struct FriendsListPacket {
    pub owner_guid: u32,
    pub friends: Vec<FriendEntry>,
}

impl FriendsListPacket {
    pub fn get_separate_packets(&self) -> Vec<Vec<u8>> {
        FriendsListDataSource {
            friends: self.friends.clone(),
        }
        .serialize_as_separate_packets()
    }
}

impl SerializePacket for FriendsListPacket {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        if let Some(first_packet) = self.get_separate_packets().first() {
            buffer.extend(first_packet);
        }
    }
}

#[derive(Debug, Clone)]
pub struct SocialCapabilitiesPacket {
    pub player_guid: u32,
    pub can_add_friends: bool,
    pub can_send_messages: bool,
    pub can_create_groups: bool,
    pub max_friends: u16,
    pub current_friends: u16,
}

impl SerializePacket for SocialCapabilitiesPacket {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        OpCode::Ui.serialize(buffer);
        0x23u16.serialize(buffer);
        self.player_guid.serialize(buffer);
        (if self.can_add_friends { 1u8 } else { 0u8 }).serialize(buffer);
        (if self.can_send_messages { 1u8 } else { 0u8 }).serialize(buffer);
        (if self.can_create_groups { 1u8 } else { 0u8 }).serialize(buffer);
        self.max_friends.serialize(buffer);
        self.current_friends.serialize(buffer);
    }
}

#[derive(Debug, Clone)]
pub struct SocialStateDataSource {
    pub player_guid: u32,
    pub is_social_enabled: bool,
    pub friend_count: u16,
    pub pending_requests: u16,
    pub blocked_count: u16,
}

impl SerializePacket for SocialStateDataSource {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        OpCode::Ui.serialize(buffer);

        let ds_name = "BaseClient.SocialState";
        let name_bytes = ds_name.as_bytes();
        (name_bytes.len() as u16).serialize(buffer);
        buffer.extend_from_slice(name_bytes);

        self.player_guid.serialize(buffer);
        (if self.is_social_enabled { 1u8 } else { 0u8 }).serialize(buffer);
        self.friend_count.serialize(buffer);
        self.pending_requests.serialize(buffer);
        self.blocked_count.serialize(buffer);
    }
}

pub fn initialize_social_system(player_guid: u32, player_name: String) -> Vec<Vec<u8>> {
    let mut packets: Vec<Vec<u8>> = Vec::new();

    let init_packet = SocialSystemInitPacket {
        version: 1,
        features_enabled: 0x0000000F,
    };
    let mut init_buffer = Vec::new();
    init_packet.serialize(&mut init_buffer);
    packets.push(init_buffer);

    let identity_packet = PlayerSocialIdentityPacket {
        player_guid,
        display_name: player_name.clone(),
        social_id: player_guid as u64,
        social_status: 1,
    };
    let mut identity_buffer = Vec::new();
    identity_packet.serialize(&mut identity_buffer);
    packets.push(identity_buffer);

    let capabilities_packet = SocialCapabilitiesPacket {
        player_guid,
        can_add_friends: true,
        can_send_messages: true,
        can_create_groups: true,
        max_friends: 100,
        current_friends: 0,
    };
    let mut capabilities_buffer = Vec::new();
    capabilities_packet.serialize(&mut capabilities_buffer);
    packets.push(capabilities_buffer);

    let social_state = SocialStateDataSource {
        player_guid,
        is_social_enabled: true,
        friend_count: 0,
        pending_requests: 0,
        blocked_count: 0,
    };
    let mut state_buffer = Vec::new();
    social_state.serialize(&mut state_buffer);
    packets.push(state_buffer);

    packets
}

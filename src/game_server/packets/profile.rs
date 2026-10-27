use packet_serialize::{DeserializePacket, SerializePacket};

use super::OpCode;

#[derive(Copy, Clone, Debug)]
pub enum ProfileOpCode {
    Request = 0x1,
    Response = 0x2,
}

impl SerializePacket for ProfileOpCode {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        OpCode::Profile.serialize(buffer);
        (*self as u16).serialize(buffer);
    }
}

#[derive(Clone, SerializePacket)]
pub struct SocialProfileMinigameScore {
    pub game_name: String,
    pub game_score: u32,
    pub rank: u32,
    pub play_time: u32,
    pub times_played: u32,
    pub game_icon: String,
}

#[derive(Clone, SerializePacket)]
pub struct SocialProfileAchievement {
    pub trophy_progress: u32,
    pub is_complete: bool,
    pub progress: u32,
    pub progress_text: String,
    pub points: u32,
    pub trophy_icon: String,
    pub category_name: String,
    pub stage_name: String,
}

#[derive(Clone, SerializePacket)]
pub struct SocialProfileInfo {
    pub profile_type: String,
    pub selection: String,
    pub icon: String,
}

#[derive(Clone, SerializePacket)]
pub struct MySocialProfileSchemaPacket {
    pub player_guid: u32,
    pub player_name: String,
    pub creation_date: String,
    pub is_friend: bool,
    pub is_ignored: bool,
    pub minigame_scores: Vec<SocialProfileMinigameScore>,
    pub achievements: Vec<SocialProfileAchievement>,
    pub social: Vec<SocialProfileInfo>,
    pub is_editable: bool,

    pub selected_hero_id: u32,
    pub selected_hero_name: String,
    pub selected_quote_id: u32,
    pub selected_quote_text: String,
    pub selected_hobby_id: u32,
    pub selected_hobby_name: String,
}

#[derive(Clone, SerializePacket)]
pub struct SelectedSocialProfileSchemaPacket {
    pub player_name: String,
    pub creation_date: String,
    pub is_friend: bool,
    pub is_ignored: bool,
    pub minigame_scores: Vec<SocialProfileMinigameScore>,
    pub achievements: Vec<SocialProfileAchievement>,
    pub social: Vec<SocialProfileInfo>,
    pub is_editable: bool,
}

pub struct DataSourcePacket {
    pub data_source_name: String,
    pub data: MySocialProfileSchemaPacket,
}

impl SerializePacket for DataSourcePacket {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        crate::game_server::packets::OpCode::Ui.serialize(buffer);

        let name_bytes = self.data_source_name.as_bytes();
        (name_bytes.len() as u16).serialize(buffer);
        buffer.extend_from_slice(name_bytes);

        self.data.serialize(buffer);

        crate::debug!(
            "[DATASOURCE]  Serialized DataSource: {} with {} bytes",
            self.data_source_name,
            buffer.len()
        );
    }
}

pub struct SelectedSocialProfileDataSourcePacket {
    pub data_source_name: String,
    pub data: SelectedSocialProfileSchemaPacket,
}

impl SerializePacket for SelectedSocialProfileDataSourcePacket {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        crate::game_server::packets::OpCode::Ui.serialize(buffer);

        let name_bytes = self.data_source_name.as_bytes();
        (name_bytes.len() as u16).serialize(buffer);
        buffer.extend_from_slice(name_bytes);

        self.data.serialize(buffer);

        crate::debug!(
            "[DATASOURCE]  Serialized SelectedSocialProfile DataSource with {} bytes",
            buffer.len()
        );
    }
}

pub struct PlayerInfoDataSourcePacket {
    pub data_source_name: String,
    pub data: PlayerInfoSchemaPacket,
}

impl SerializePacket for PlayerInfoDataSourcePacket {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        crate::game_server::packets::OpCode::Ui.serialize(buffer);

        let name_bytes = self.data_source_name.as_bytes();
        (name_bytes.len() as u16).serialize(buffer);
        buffer.extend_from_slice(name_bytes);

        self.data.serialize(buffer);

        crate::debug!(
            "[DATASOURCE]  Serialized PlayerInfo DataSource with {} bytes",
            buffer.len()
        );
    }
}

#[derive(SerializePacket)]
pub struct PlayerInfoSchemaPacket {
    pub guid: u32,
    pub name: String,
    pub num_coins: u32,
    pub wallet: u32,
    pub creation_date: String,
    pub age: u32,
    pub play_time: u32,
    pub is_member: bool,
    pub gender: u32,
    pub race: u32,
}

impl DataSourcePacket {
    pub fn serialize(&self) -> Vec<u8> {
        let mut buffer = Vec::new();
        SerializePacket::serialize(self, &mut buffer);
        buffer
    }
}

impl SelectedSocialProfileDataSourcePacket {
    pub fn serialize(&self) -> Vec<u8> {
        let mut buffer = Vec::new();
        SerializePacket::serialize(self, &mut buffer);
        buffer
    }
}

impl PlayerInfoDataSourcePacket {
    pub fn serialize(&self) -> Vec<u8> {
        let mut buffer = Vec::new();
        SerializePacket::serialize(self, &mut buffer);
        buffer
    }
}

#[derive(DeserializePacket, Debug, Clone)]
pub struct ProfileRequest {
    pub sub_type: u32,
    pub target_player_guid: u32,
    pub unknown_data: Vec<u8>,
}

#[derive(SerializePacket, Debug, Clone)]
pub struct ProfileResponse {
    pub sub_type: u32,
    pub player_guid: u32,
    pub status: u32,
}

use crate::game_server::packets::GamePacket;

#[derive(SerializePacket)]
pub struct ProfileResponseHeader;

impl GamePacket for ProfileResponse {
    type Header = ProfileResponseHeader;
    const HEADER: Self::Header = ProfileResponseHeader;
}

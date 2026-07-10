use packet_serialize::SerializePacket;

#[derive(Debug, Clone)]
pub struct CommandPacketSetProfile {
    pub player_guid: u32,
    pub profile_data: ProfileData,
}

#[derive(Debug, Clone)]
pub struct ProfileData {
    pub hero_id: u32,
    pub hero_name: String,
    pub quote_id: u32,
    pub quote_text: String,
    pub hobby_id: u32,
    pub hobby_name: String,
    pub total_score: u32,
    pub highest_score: u32,
    pub games_played: u32,
    pub rank: u32,
    pub experience: u32,
    pub credits: u32,
    pub is_editable: bool,
}

impl SerializePacket for CommandPacketSetProfile {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        buffer.extend_from_slice(&0xa2u16.to_le_bytes());

        buffer.extend_from_slice(&self.player_guid.to_le_bytes());

        buffer.extend_from_slice(&self.profile_data.hero_id.to_le_bytes());

        let hero_name_bytes = self.profile_data.hero_name.as_bytes();
        buffer.extend_from_slice(&(hero_name_bytes.len() as u16).to_le_bytes());
        buffer.extend_from_slice(hero_name_bytes);

        buffer.extend_from_slice(&self.profile_data.quote_id.to_le_bytes());
        let quote_bytes = self.profile_data.quote_text.as_bytes();
        buffer.extend_from_slice(&(quote_bytes.len() as u16).to_le_bytes());
        buffer.extend_from_slice(quote_bytes);

        buffer.extend_from_slice(&self.profile_data.hobby_id.to_le_bytes());
        let hobby_bytes = self.profile_data.hobby_name.as_bytes();
        buffer.extend_from_slice(&(hobby_bytes.len() as u16).to_le_bytes());
        buffer.extend_from_slice(hobby_bytes);

        buffer.extend_from_slice(&self.profile_data.total_score.to_le_bytes());
        buffer.extend_from_slice(&self.profile_data.highest_score.to_le_bytes());
        buffer.extend_from_slice(&self.profile_data.games_played.to_le_bytes());
        buffer.extend_from_slice(&self.profile_data.rank.to_le_bytes());
        buffer.extend_from_slice(&self.profile_data.experience.to_le_bytes());
        buffer.extend_from_slice(&self.profile_data.credits.to_le_bytes());

        buffer.push(if self.profile_data.is_editable { 1 } else { 0 });
    }
}

#[derive(Debug, Clone)]
pub struct ClientUpdatePacketUpdateProfileExperience {
    pub player_guid: u32,
    pub experience: u32,
    pub level: u32,
}

impl SerializePacket for ClientUpdatePacketUpdateProfileExperience {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        buffer.extend_from_slice(&0x51u16.to_le_bytes());

        buffer.extend_from_slice(&self.player_guid.to_le_bytes());
        buffer.extend_from_slice(&self.experience.to_le_bytes());
        buffer.extend_from_slice(&self.level.to_le_bytes());
    }
}

#[derive(Debug, Clone)]
pub struct ClientUpdatePacketUpdateProfileRank {
    pub player_guid: u32,
    pub rank: u32,
    pub rank_category: String,
}

impl SerializePacket for ClientUpdatePacketUpdateProfileRank {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        buffer.extend_from_slice(&0x52u16.to_le_bytes());

        buffer.extend_from_slice(&self.player_guid.to_le_bytes());
        buffer.extend_from_slice(&self.rank.to_le_bytes());

        let rank_category_bytes = self.rank_category.as_bytes();
        buffer.extend_from_slice(&(rank_category_bytes.len() as u16).to_le_bytes());
        buffer.extend_from_slice(rank_category_bytes);
    }
}

#[derive(Debug, Clone)]
pub struct BaseSocialPacket {
    pub packet_type: SocialPacketType,
    pub source_player_guid: u32,
    pub target_player_guid: u32,
    pub social_data: Vec<u8>,
}

#[derive(Debug, Clone)]
pub enum SocialPacketType {
    InviteAccept = 1,
    InviteReject = 2,
    FriendRequest = 3,
    FriendResponse = 4,
    ProfileView = 5,
}

impl SerializePacket for BaseSocialPacket {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        buffer.extend_from_slice(&0x53u16.to_le_bytes());

        buffer.extend_from_slice(&(self.packet_type.clone() as u32).to_le_bytes());
        buffer.extend_from_slice(&self.source_player_guid.to_le_bytes());
        buffer.extend_from_slice(&self.target_player_guid.to_le_bytes());

        buffer.extend_from_slice(&(self.social_data.len() as u16).to_le_bytes());
        buffer.extend_from_slice(&self.social_data);
    }
}

#[derive(Debug, Clone)]
pub struct ProfileOwnershipPacket {
    pub viewing_player_guid: u32,
    pub profile_owner_guid: u32,
    pub is_own_profile: bool,
    pub can_edit: bool,
    pub can_friend: bool,
}

impl SerializePacket for ProfileOwnershipPacket {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        buffer.extend_from_slice(&0xa4u16.to_le_bytes());

        buffer.extend_from_slice(&self.viewing_player_guid.to_le_bytes());
        buffer.extend_from_slice(&self.profile_owner_guid.to_le_bytes());
        buffer.push(if self.is_own_profile { 1 } else { 0 });
        buffer.push(if self.can_edit { 1 } else { 0 });
        buffer.push(if self.can_friend { 1 } else { 0 });
    }
}

pub fn create_profile_data_from_config(
    profile_config: &crate::game_server::profile_config::ProfileConfig,
    player_data: &crate::database::repositories::PlayerData,
    is_editable: bool,
) -> ProfileData {
    let hero = profile_config
        .social_profile_options
        .heroes
        .first()
        .unwrap_or(&profile_config.social_profile_options.heroes[0]);

    let quote_text = "A Jedi's strength flows from the Force.".to_string();

    let hobby_name = "Lightsaber Training".to_string();

    ProfileData {
        hero_id: hero.id,
        hero_name: hero.character_name.clone(),
        quote_id: 1,
        quote_text,
        hobby_id: 1,
        hobby_name,
        total_score: 0,
        highest_score: 0,
        games_played: 0,
        rank: 1,
        experience: 0,
        credits: player_data.credits as u32,
        is_editable,
    }
}

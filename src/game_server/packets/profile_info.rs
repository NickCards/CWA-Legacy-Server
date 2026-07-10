use packet_serialize::SerializePacket;

use super::OpCode;

pub struct SocialPacketProfileInfo {
    pub profile_guid: u64,

    pub player_name: String,

    pub most_played_minigame_id: u32,

    pub unknown_194: u32,

    pub is_online: bool,

    pub unknown_2c: u32,

    pub last_login: u64,

    pub selected_likes: Vec<u32>,

    pub gear: Vec<(u32, u32)>,

    pub minigame_scores: Vec<MinigameScoreEntry>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct MinigameScoreEntry {
    pub stage_guid: u32,

    pub score: u32,

    pub time: u32,

    pub times_played: u32,

    pub rank: u32,

    pub unknown_4: u32,
}

impl SocialPacketProfileInfo {
    pub fn new_empty(
        profile_guid: u64,
        player_name: String,
        is_online: bool,
        last_login: u64,
    ) -> Self {
        Self {
            profile_guid,
            player_name,
            most_played_minigame_id: 0,
            unknown_194: 0,
            is_online,
            unknown_2c: 0,
            last_login,
            selected_likes: Vec::new(),
            gear: Vec::new(),
            minigame_scores: Vec::new(),
        }
    }

    pub fn add_like(&mut self, id: u32) {
        if id != 0 && !self.selected_likes.contains(&id) {
            self.selected_likes.push(id);
        }
    }

    pub fn add_gear(&mut self, slot_id: u32, item_id: u32) {
        if item_id != 0 {
            self.gear.push((slot_id, item_id));
        }
    }

    pub fn add_minigame_score(
        &mut self,
        stage_guid: u32,
        score: u32,
        time: u32,
        times_played: u32,
        rank: u32,
    ) {
        if stage_guid == 0 {
            return;
        }
        self.minigame_scores.push(MinigameScoreEntry {
            stage_guid,
            score,
            time,
            times_played,
            rank,
            unknown_4: 0,
        });
    }

    pub fn serialize_raw(&self) -> Vec<u8> {
        let mut buffer = Vec::new();

        OpCode::Profile.serialize(&mut buffer);
        1u16.serialize(&mut buffer);

        self.profile_guid.serialize(&mut buffer);

        let name_bytes = self.player_name.as_bytes();
        (name_bytes.len() as u32).serialize(&mut buffer);
        buffer.extend_from_slice(name_bytes);

        self.most_played_minigame_id.serialize(&mut buffer);

        (self.selected_likes.len() as u32).serialize(&mut buffer);
        for like_id in &self.selected_likes {
            like_id.serialize(&mut buffer);
        }

        0u32.serialize(&mut buffer);

        0u32.serialize(&mut buffer);

        self.unknown_194.serialize(&mut buffer);

        0u32.serialize(&mut buffer);

        0u32.serialize(&mut buffer);

        0u32.serialize(&mut buffer);

        (self.is_online as u8).serialize(&mut buffer);

        0u32.serialize(&mut buffer);

        0u32.serialize(&mut buffer);

        self.unknown_2c.serialize(&mut buffer);

        0u32.serialize(&mut buffer);

        0u32.serialize(&mut buffer);

        (self.gear.len() as u32).serialize(&mut buffer);
        for (slot_id, item_id) in &self.gear {
            slot_id.serialize(&mut buffer);
            slot_id.serialize(&mut buffer);
            item_id.serialize(&mut buffer);
        }

        0u32.serialize(&mut buffer);

        0u32.serialize(&mut buffer);

        0u32.serialize(&mut buffer);

        self.last_login.serialize(&mut buffer);

        buffer
    }
}

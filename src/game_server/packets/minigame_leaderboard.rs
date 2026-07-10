use packet_serialize::SerializePacket;

use super::OpCode;

#[derive(Debug, Clone)]
pub struct GameTopScoreEntry {
    pub player_guid: u64,
    pub player_name: String,

    pub stage_guid: u32,
    pub score: u32,

    pub time: u32,
    pub times_played: u32,
    pub rank: u32,
}

#[derive(Debug, Clone)]
pub struct SocialPacketGameTopScores {
    pub stage_guid: u32,
    pub entries: Vec<GameTopScoreEntry>,
}

impl SocialPacketGameTopScores {
    pub fn serialize_raw(&self) -> Vec<u8> {
        let mut buffer = Vec::new();

        OpCode::Profile.serialize(&mut buffer);
        0x000au16.serialize(&mut buffer);

        self.stage_guid.serialize(&mut buffer);
        (self.entries.len() as u32).serialize(&mut buffer);
        for entry in &self.entries {
            write_high_score_entry(&mut buffer, entry);
        }

        buffer
    }
}

fn write_high_score_entry(buffer: &mut Vec<u8>, entry: &GameTopScoreEntry) {
    entry.player_guid.serialize(buffer);

    let name_bytes = entry.player_name.as_bytes();
    (name_bytes.len() as u32).serialize(buffer);
    buffer.extend_from_slice(name_bytes);

    entry.stage_guid.serialize(buffer);
    entry.score.serialize(buffer);
    entry.time.serialize(buffer);
    entry.times_played.serialize(buffer);
    entry.rank.serialize(buffer);
}

#[derive(Debug, Clone)]
pub struct SocialPacketHighScoreUpdate {
    pub entry: GameTopScoreEntry,
}

impl SocialPacketHighScoreUpdate {
    pub fn serialize_raw(&self) -> Vec<u8> {
        let mut buffer = Vec::new();

        OpCode::Profile.serialize(&mut buffer);
        0x0006u16.serialize(&mut buffer);

        write_high_score_entry(&mut buffer, &self.entry);

        buffer
    }
}

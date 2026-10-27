
use super::{item::Attachment, GamePacket, OpCode};
use packet_serialize::{DeserializePacket, DeserializePacketError, SerializePacket};
use std::io::{Cursor, Error, ErrorKind, Read};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortraitKind {
    Data,
    Headshot,
    Portrait,
    TcgPortrait,
}
impl PortraitKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Data => "Data",
            Self::Headshot => "Headshot",
            Self::Portrait => "Portrait",
            Self::TcgPortrait => "TcgPortrait",
        }
    }
}
#[derive(Debug)]
pub struct PortraitDataRequest {
    pub player_guid: u64,
    pub kind: PortraitKind,
}
fn invalid(message: &'static str) -> DeserializePacketError {
    Error::new(ErrorKind::InvalidData, message).into()
}
pub fn require_end(cursor: &Cursor<&[u8]>) -> Result<(), DeserializePacketError> {
    if cursor.position() != cursor.get_ref().len() as u64 {
        return Err(invalid("trailing portrait request bytes"));
    }
    Ok(())
}
impl DeserializePacket for PortraitDataRequest {
    fn deserialize(cursor: &mut Cursor<&[u8]>) -> Result<Self, DeserializePacketError> {

        let player_guid = u64::deserialize(cursor)?;
        let length = u32::deserialize(cursor)? as usize;
        let mut bytes = [0u8; 16];
        if length > bytes.len() {
            return Err(invalid("portrait kind too long"));
        }
        cursor.read_exact(&mut bytes[..length])?;
        let kind = match &bytes[..length] {
            b"Data" => PortraitKind::Data,
            b"Headshot" => PortraitKind::Headshot,
            b"Portrait" => PortraitKind::Portrait,
            b"TcgPortrait" => PortraitKind::TcgPortrait,
            _ => return Err(invalid("unknown portrait kind")),
        };
        require_end(cursor)?;
        Ok(Self { player_guid, kind })
    }
}
#[derive(Debug, DeserializePacket)]
pub struct GeneratePortraitRequest {

    pub flag: u8,
    pub parameter1: u32,
    pub parameter2: u32,
}
#[derive(Clone, Default)]
pub struct PortraitAppearance {
    pub player_guid: u64,
    pub body_model: u32,
    pub attachments: Vec<Attachment>,
    pub head_model: String,
    pub hair_model: String,
    pub hair_color: u32,
    pub eye_color: u32,
    pub skin_tone: String,
    pub face_paint: String,
    pub facial_hair: String,
}
impl PortraitAppearance {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.player_guid == 0 || self.player_guid == u64::MAX || self.body_model == 0 {
            return Err("missing character identity/body model");
        }

        for text in [
            &self.head_model,
            &self.hair_model,
            &self.skin_tone,
            &self.face_paint,
            &self.facial_hair,
        ]
        .into_iter()
        .chain(
            self.attachments
                .iter()
                .flat_map(|a| [&a.model_name, &a.texture_alias, &a.tint_alias]),
        ) {
            if text.len() >= 128 || text.contains('\0') {
                return Err("invalid native appearance resource string");
            }
        }
        Ok(())
    }
}
impl SerializePacket for PortraitAppearance {
    fn serialize(&self, buffer: &mut Vec<u8>) {

        0u32.serialize(buffer);
        2u32.serialize(buffer);
        self.player_guid.serialize(buffer);
        self.body_model.serialize(buffer);
        self.attachments.serialize(buffer);
        self.head_model.serialize(buffer);
        self.hair_model.serialize(buffer);
        self.hair_color.serialize(buffer);
        self.eye_color.serialize(buffer);
        self.skin_tone.serialize(buffer);
        self.face_paint.serialize(buffer);
        self.facial_hair.serialize(buffer);
        0u32.serialize(buffer);
        0f32.serialize(buffer);
        300u32.serialize(buffer);
        300u32.serialize(buffer);
        "Portrait".to_string().serialize(buffer);
        0u32.serialize(buffer);
    }
}
pub struct PortraitDataResponse {
    pub kind: PortraitKind,
    pub appearance: PortraitAppearance,
    pub image: Vec<u8>,
}
impl SerializePacket for PortraitDataResponse {
    fn serialize(&self, buffer: &mut Vec<u8>) {

        self.appearance.player_guid.serialize(buffer);
        self.kind.as_str().to_string().serialize(buffer);
        false.serialize(buffer);
        self.appearance.serialize(buffer);
        self.image.serialize(buffer);
    }
}
impl GamePacket for PortraitDataResponse {
    type Header = PortraitResponseHeader;
    const HEADER: Self::Header = PortraitResponseHeader;
}

pub struct PortraitResponseHeader;
impl SerializePacket for PortraitResponseHeader {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        OpCode::Portrait.serialize(buffer);
        4u16.serialize(buffer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game_server::packets::item::EquipmentSlot;

    #[test]
    fn portrait_response_matches_native_reader_fixture() {

        let hex = "9b0004000200000078563412040000004461746100000000000200000002000000785634120b00000001000000010000004d0100000054010000004344332211090000000100000001000000480100000052020000000300000001000000530100000046010000004200000000000000002c0100002c01000008000000506f7274726169740000000000000000";
        let expected: Vec<u8> = hex
            .as_bytes()
            .chunks_exact(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect();
        let response = PortraitDataResponse {
            kind: PortraitKind::Data,
            image: vec![],
            appearance: PortraitAppearance {
                player_guid: 0x1234567800000002,
                body_model: 11,
                attachments: vec![Attachment {
                    model_name: "M".into(),
                    texture_alias: "T".into(),
                    tint_alias: "C".into(),
                    tint: 0x11223344,
                    composite_effect: 9,
                    slot: EquipmentSlot::Head,
                }],
                head_model: "H".into(),
                hair_model: "R".into(),
                hair_color: 2,
                eye_color: 3,
                skin_tone: "S".into(),
                face_paint: "F".into(),
                facial_hair: "B".into(),
            },
        };
        assert_eq!(GamePacket::serialize(&response), expected);
        assert_eq!(expected.len(), 141);
    }

    #[test]
    fn portrait_request_preserves_guid_and_rejects_truncated_or_extra_bytes() {
        let bytes = [
            2, 0, 0, 0, 0x78, 0x56, 0x34, 0x12, 8, 0, 0, 0, b'H', b'e', b'a', b'd', b's', b'h',
            b'o', b't',
        ];
        let request = PortraitDataRequest::deserialize(&mut Cursor::new(bytes.as_slice())).unwrap();
        assert_eq!(request.player_guid, 0x1234567800000002);
        assert_eq!(request.kind, PortraitKind::Headshot);
        for end in 0..bytes.len() {
            assert!(PortraitDataRequest::deserialize(&mut Cursor::new(&bytes[..end])).is_err());
        }
        let mut extra = bytes.to_vec();
        extra.push(0);
        assert!(PortraitDataRequest::deserialize(&mut Cursor::new(extra.as_slice())).is_err());
        extra[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(PortraitDataRequest::deserialize(&mut Cursor::new(extra.as_slice())).is_err());
    }

    #[test]
    fn portrait_generation_request_has_no_customization_semantics() {

        let bytes = [1, 1, 0, 0, 0, 0, 0, 0, 0];
        let mut cursor = Cursor::new(bytes.as_slice());
        let request = GeneratePortraitRequest::deserialize(&mut cursor).unwrap();
        assert_eq!(
            (request.flag, request.parameter1, request.parameter2),
            (1, 1, 0)
        );
        require_end(&cursor).unwrap();
        for end in 0..bytes.len() {
            assert!(GeneratePortraitRequest::deserialize(&mut Cursor::new(&bytes[..end])).is_err());
        }
    }

    #[test]
    fn portrait_rejects_missing_body_and_unsafe_resource_strings() {
        let mut appearance = PortraitAppearance::default();
        assert!(appearance.validate().is_err());
        appearance.player_guid = 2;
        appearance.body_model = 484;
        assert!(appearance.validate().is_ok());
        appearance.hair_model = "x".repeat(128);
        assert!(appearance.validate().is_err());
        appearance.hair_model = "a\0b".into();
        assert!(appearance.validate().is_err());
    }

    #[test]
    fn portrait_image_appends_length_and_bytes_without_changing_appearance() {
        let mut response = PortraitDataResponse {
            kind: PortraitKind::Headshot,
            appearance: PortraitAppearance {
                player_guid: 2,
                body_model: 11,
                ..Default::default()
            },
            image: vec![],
        };
        let empty = GamePacket::serialize(&response);
        response.image = vec![0x89, b'P', b'N', b'G'];
        let with_image = GamePacket::serialize(&response);
        assert_eq!(&empty[..empty.len() - 4], &with_image[..empty.len() - 4]);
        assert_eq!(
            &with_image[empty.len() - 4..],
            &[4, 0, 0, 0, 0x89, b'P', b'N', b'G']
        );
    }
}

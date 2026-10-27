use packet_serialize::{DeserializePacket, DeserializePacketError};
use std::io::{Cursor, Read};

#[derive(Debug, Clone)]
pub struct UiButtonClickPacket {
    pub interaction_count: u32,
    pub interactions: Vec<UiInteraction>,
}

#[derive(Debug, Clone)]
pub struct UiInteraction {
    pub button_id: u32,
    pub button_name: String,
    pub trailer: [u8; 4],
}

impl DeserializePacket for UiButtonClickPacket {
    fn deserialize(cursor: &mut Cursor<&[u8]>) -> Result<Self, DeserializePacketError> {
        let interaction_count = u32::deserialize(cursor)?;
        let mut interactions = Vec::with_capacity(interaction_count as usize);

        for _ in 0..interaction_count {
            let button_id = u32::deserialize(cursor)?;
            let button_name_length = u32::deserialize(cursor)?;

            let mut name_bytes = vec![0u8; button_name_length as usize];
            cursor.read_exact(&mut name_bytes)?;
            let button_name = String::from_utf8_lossy(&name_bytes).to_string();

            let mut trailer = [0u8; 4];
            cursor.read_exact(&mut trailer)?;

            interactions.push(UiInteraction {
                button_id,
                button_name,
                trailer,
            });
        }

        Ok(Self {
            interaction_count,
            interactions,
        })
    }
}

pub fn handle_ui_button_click(sender: u32, packet: &UiButtonClickPacket) -> Option<Vec<Vec<u8>>> {
    use crate::{debug, info};

    for interaction in &packet.interactions {
        debug!(
            " UI BUTTON CLICK: button_id=0x{:08x}, name={}",
            interaction.button_id, interaction.button_name
        );

        if interaction.button_name.contains("showSocial") {
            debug!("    SOCIAL WINDOW OPENING via UiButtonClick!");

            let player_name = "BLASTER NICESHOT";

            return Some(
                crate::game_server::packets::social_window::handle_social_window_open(
                    sender,
                    player_name,
                ),
            );
        }

        if interaction.button_name.contains("Profile")
            || interaction.button_name.contains("profile")
        {
            debug!("    Profile-related button clicked");

            return Some(
                crate::game_server::packets::social_window::handle_social_profile_button(
                    sender, sender,
                ),
            );
        }

        if interaction.button_name.contains("exitClient") {
            debug!("    Exit button clicked");
        }

        if interaction.button_name.contains("toggleCommunicator") {
            debug!("    Communicator toggled");
        }
    }

    None
}

use crate::game_server::packets::OpCode;
use packet_serialize::SerializePacket;

#[derive(Debug, Clone)]
pub struct SocialWindowStatePacket {
    pub player_guid: u32,
    pub profile_button_enabled: bool,
    pub can_view_own_profile: bool,
    pub can_edit_own_profile: bool,
    pub friend_count: u16,
    pub pending_count: u16,
    pub blocked_count: u16,
}

impl SerializePacket for SocialWindowStatePacket {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        OpCode::Ui.serialize(buffer);
        0x30u16.serialize(buffer);

        self.player_guid.serialize(buffer);
        (if self.profile_button_enabled {
            1u8
        } else {
            0u8
        })
        .serialize(buffer);
        (if self.can_view_own_profile { 1u8 } else { 0u8 }).serialize(buffer);
        (if self.can_edit_own_profile { 1u8 } else { 0u8 }).serialize(buffer);
        self.friend_count.serialize(buffer);
        self.pending_count.serialize(buffer);
        self.blocked_count.serialize(buffer);

        crate::debug!(
            " Sent SocialWindowState: player={}, profile_enabled={}, can_edit={}",
            self.player_guid,
            self.profile_button_enabled,
            self.can_edit_own_profile
        );
    }
}

impl SocialWindowStatePacket {
    pub fn new(player_guid: u32) -> Self {
        Self {
            player_guid,
            profile_button_enabled: true,
            can_view_own_profile: true,
            can_edit_own_profile: true,
            friend_count: 0,
            pending_count: 0,
            blocked_count: 0,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum ProfileAccessMode {
    OwnProfileEditable = 1,
    OtherProfileViewOnly = 2,
    ProfileDisabled = 3,
}

#[derive(Debug, Clone)]
pub struct ProfileAccessEnablePacket {
    pub player_guid: u32,
    pub access_mode: ProfileAccessMode,
}

impl SerializePacket for ProfileAccessEnablePacket {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        OpCode::Ui.serialize(buffer);
        0x31u16.serialize(buffer);

        self.player_guid.serialize(buffer);
        (self.access_mode as u8).serialize(buffer);

        crate::debug!(
            " Sent ProfileAccessEnable: player={}, mode={:?}",
            self.player_guid,
            self.access_mode
        );
    }
}

#[derive(Debug, Clone)]
pub struct SocialProfileContextPacket {
    pub player_guid: u32,
    pub is_viewing_own_profile: bool,
    pub target_profile_guid: u32,
    pub social_relationship: u8,
}

impl SerializePacket for SocialProfileContextPacket {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        OpCode::Ui.serialize(buffer);
        0x32u16.serialize(buffer);

        self.player_guid.serialize(buffer);
        (if self.is_viewing_own_profile {
            1u8
        } else {
            0u8
        })
        .serialize(buffer);
        self.target_profile_guid.serialize(buffer);
        self.social_relationship.serialize(buffer);

        crate::debug!(
            " Sent SocialProfileContext: viewer={}, own_profile={}, target={}",
            self.player_guid,
            self.is_viewing_own_profile,
            self.target_profile_guid
        );
    }
}

pub fn handle_social_window_open(sender: u32, player_name: &str) -> Vec<Vec<u8>> {
    use crate::{debug, info};

    debug!(
        " SOCIAL WINDOW OPENED by player {} ({})",
        sender, player_name
    );

    let mut packets: Vec<Vec<u8>> = Vec::new();

    let state = SocialWindowStatePacket::new(sender);
    let mut state_buffer = Vec::new();
    state.serialize(&mut state_buffer);
    packets.push(state_buffer);

    let identity = crate::game_server::packets::social_system::PlayerSocialIdentityPacket {
        player_guid: sender,
        display_name: player_name.to_string(),
        social_id: sender as u64,
        social_status: 1,
    };
    let mut identity_buffer = Vec::new();
    identity.serialize(&mut identity_buffer);
    packets.push(identity_buffer);

    let profile_enable = ProfileAccessEnablePacket {
        player_guid: sender,
        access_mode: ProfileAccessMode::OwnProfileEditable,
    };
    let mut profile_buffer = Vec::new();
    profile_enable.serialize(&mut profile_buffer);
    packets.push(profile_buffer);

    let context = SocialProfileContextPacket {
        player_guid: sender,
        is_viewing_own_profile: true,
        target_profile_guid: sender,
        social_relationship: 0,
    };
    let mut context_buffer = Vec::new();
    context.serialize(&mut context_buffer);
    packets.push(context_buffer);

    let friends_list = crate::game_server::packets::social_system::FriendsListPacket {
        owner_guid: sender,
        friends: vec![],
    };
    for pkt in friends_list.get_separate_packets() {
        packets.push(crate::game_server::wrap_in_tunneled_client(&pkt));
    }

    debug!(
        " Created {} separate social window packets",
        packets.len()
    );

    packets
}

pub fn handle_social_profile_button(sender: u32, target_guid: u32) -> Vec<Vec<u8>> {
    use crate::{debug, info};

    debug!(" PROFILE BUTTON CLICKED in social window");
    debug!("   - Viewer: {}", sender);
    debug!("   - Target: {}", target_guid);

    let mut packets: Vec<Vec<u8>> = Vec::new();

    if sender == target_guid {
        debug!("    Viewing OWN profile - enabling edit mode");

        let context = SocialProfileContextPacket {
            player_guid: sender,
            is_viewing_own_profile: true,
            target_profile_guid: sender,
            social_relationship: 0,
        };
        let mut context_buffer = Vec::new();
        context.serialize(&mut context_buffer);
        packets.push(context_buffer);

        let access = ProfileAccessEnablePacket {
            player_guid: sender,
            access_mode: ProfileAccessMode::OwnProfileEditable,
        };
        let mut access_buffer = Vec::new();
        access.serialize(&mut access_buffer);
        packets.push(access_buffer);
    } else {
        debug!("    Viewing OTHER player's profile - view only mode");

        let context = SocialProfileContextPacket {
            player_guid: sender,
            is_viewing_own_profile: false,
            target_profile_guid: target_guid,
            social_relationship: 3,
        };
        let mut context_buffer = Vec::new();
        context.serialize(&mut context_buffer);
        packets.push(context_buffer);
    }

    packets
}

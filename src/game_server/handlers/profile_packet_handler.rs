use crate::game_server::{
    packets::{
        profile::{ProfileRequest, ProfileResponse},
        profile_packets::{
            create_profile_data_from_config, BaseSocialPacket,
            ClientUpdatePacketUpdateProfileExperience, CommandPacketSetProfile, ProfileData,
            ProfileOwnershipPacket, SocialPacketType,
        },
        GamePacket,
    },
    GameServer,
};
use crate::{debug, info};
use packet_serialize::SerializePacket;

pub fn process_profile_packet_request(
    server: &GameServer,
    sender: u32,
    profile_request: &ProfileRequest,
) -> Vec<u8> {
    debug!("PROFILE STATE ANALYSIS:");
    debug!("   - Sender: {}", sender);
    debug!("   - Target: {}", profile_request.target_player_guid);
    debug!("   - Sub Type: {}", profile_request.sub_type);
    debug!("   - Request Time: {:?}", std::time::Instant::now());

    match server.session_validator().validate_client_session(sender) {
        Ok(validated_session) => {
            debug!("   - Session Info Found:");
            debug!(
                "     * CAS Session ID: {}",
                validated_session.client_info.cas_session_id
            );
            debug!("     * Ticket: {}", validated_session.client_info.ticket);
            debug!(
                "     * Player GUID: {}",
                validated_session.session_data.player_guid
            );
            debug!(
                "     * Session Valid: {}",
                validated_session.session_data.is_valid
            );
        }
        Err(_) => {
            debug!("   - Session Info: NOT FOUND or INVALID");
        }
    }

    let is_authenticated = server.session_validator().is_client_authenticated(sender);
    debug!("   - Authentication Status: {}", is_authenticated);
    debug!(
        "   - Session Validator Active Sessions: {}",
        server.session_validator().active_session_count()
    );

    let mut packets = Vec::new();

    if !is_authenticated {
        debug!(
            "[PACKET] Unauthenticated client {} attempted profile access",
            sender
        );
        return create_profile_error_response(profile_request.sub_type);
    }

    let player_guid = sender;

    match profile_request.sub_type {
        5 => {
            debug!(
                "[PACKET] Own profile request from authenticated client: {}",
                is_authenticated
            );

            debug!("PHASE 4: Establishing social-profile context");
            let social_context =
                crate::game_server::packets::social_window::SocialProfileContextPacket {
                    player_guid: sender,
                    is_viewing_own_profile: true,
                    target_profile_guid: player_guid,
                    social_relationship: 0,
                };
            let mut context_buffer = Vec::new();
            social_context.serialize(&mut context_buffer);
            packets.extend(context_buffer);
            debug!("PHASE 4: Sent social-profile context for ownership");

            let profile_response = ProfileResponse {
                sub_type: profile_request.sub_type,
                player_guid: player_guid,
                status: 1,
            };
            packets.extend(GamePacket::serialize(&profile_response));
            debug!(
                "[PACKET] Sending ProfileResponse: sub_type={}, player_guid={}, status={}",
                profile_response.sub_type, profile_response.player_guid, profile_response.status
            );

            let _profile_config = server.profile_config();

            let _profile_data = ProfileData {
                hero_id: 20,
                hero_name: "Obi-Wan Kenobi".to_string(),
                quote_id: 1,
                quote_text: "A Jedi's strength flows from the Force.".to_string(),
                hobby_id: 1,
                hobby_name: "Lightsaber Training".to_string(),
                total_score: 0,
                highest_score: 0,
                games_played: 0,
                rank: 1,
                experience: 1000,
                credits: 10000,
                is_editable: true,
            };

            debug!("[PACKET] PHASE 1 TESTING: Multiple approaches");

            let alternative_datasources = vec![
                "BaseClient.Profile",
                "BaseClient.MyProfile",
                "BaseClient.ProfileData",
                "BaseClient.LocalPlayerProfile",
                "BaseClient.EditableProfile",
            ];

            for ds_name in &alternative_datasources {
                debug!("Testing alternative DataSource name: {}", ds_name);
            }

            let test_alternative = false;

            let context_packets = crate::game_server::handlers::player_context::PlayerContextHandler::refresh_player_context(
                server,
                sender,
                "dev_session",
            );
            packets.extend(context_packets);
            debug!("[PACKET] Refreshed player context during ProfileRequest");

            debug!("RE-ESTABLISHING Active Profile ID for ProfileRequest");
            let active_profile_packet = crate::game_server::packets::active_profile::ActiveProfileHandler::establish_active_profile_id(
                player_guid as u64,
                "dev_session",
            );
            let mut active_profile_buffer = Vec::new();
            let buffer_size_before = active_profile_buffer.len();
            active_profile_packet.serialize(&mut active_profile_buffer);
            let buffer_size_after = active_profile_buffer.len();

            if !active_profile_buffer.is_empty() {
                packets.extend(active_profile_buffer);
                debug!("ACTIVE PROFILE RE-ESTABLISHED:");
                debug!("   - Profile ID: {}", crate::game_server::packets::active_profile::ActiveProfileHandler::get_profile_id_from_guid(player_guid as u64));
                debug!("   - Player GUID: {}", player_guid);
                debug!(
                    "   - Buffer size: {} bytes",
                    buffer_size_after - buffer_size_before
                );
                debug!("   - Context: ProfileRequest handling");
            } else {
                debug!("ACTIVE PROFILE RE-ESTABLISHMENT FAILED: Empty buffer!");
            }

            use crate::game_server::packets::profile::{
                DataSourcePacket, MySocialProfileSchemaPacket, PlayerInfoDataSourcePacket,
                PlayerInfoSchemaPacket,
            };

            let fresh_profile = MySocialProfileSchemaPacket {
                player_guid: player_guid,
                player_name: "BLASTER NICESHOT".to_string(),
                creation_date: "2024-01-01".to_string(),
                is_friend: false,
                is_ignored: false,
                minigame_scores: vec![],
                achievements: vec![],
                social: vec![],
                is_editable: true,
                selected_hero_id: 20,
                selected_hero_name: "Obi-Wan Kenobi".to_string(),
                selected_quote_id: 12,
                selected_quote_text: "Quote 12".to_string(),
                selected_hobby_id: 1,
                selected_hobby_name: "Hobby 1".to_string(),
            };

            let datasource_name = if test_alternative {
                "BaseClient.Profile"
            } else {
                "BaseClient.MySocialProfile"
            };

            let fresh_datasource = DataSourcePacket {
                data_source_name: datasource_name.to_string(),
                data: fresh_profile,
            };
            packets.extend(fresh_datasource.serialize());
            debug!(
                "[PACKET] CRITICAL: Re-sent FRESH {} DataSource during ProfileRequest",
                datasource_name
            );

            debug!("APPROACH 2: Trying double-send with timing");

            let player_info_schema = PlayerInfoSchemaPacket {
                guid: player_guid,
                name: "BLASTER NICESHOT".to_string(),
                num_coins: 10000,
                wallet: 0,
                creation_date: "2008-06-15".to_string(),
                age: 25,
                play_time: 1000,
                is_member: true,
                gender: 1,
                race: 1,
            };
            let player_info_datasource = PlayerInfoDataSourcePacket {
                data_source_name: "BaseClient.PlayerInfo".to_string(),
                data: player_info_schema,
            };
            packets.extend(player_info_datasource.serialize());
            debug!("[PACKET] Re-sent PlayerInfo DataSource for ownership context during ProfileRequest");

            debug!("APPROACH 3: Attempting UI state override");
            let ui_override_packets = create_ui_state_override_packets(sender, player_guid);
            packets.extend(ui_override_packets);
        }
        7 => {
            debug!(
                "[PACKET] Other player profile request for GUID: {}",
                profile_request.target_player_guid
            );

            let profile_response = ProfileResponse {
                sub_type: profile_request.sub_type,
                player_guid: profile_request.target_player_guid,
                status: 1,
            };
            packets.extend(GamePacket::serialize(&profile_response));

            let ownership_packet = ProfileOwnershipPacket {
                viewing_player_guid: sender,
                profile_owner_guid: profile_request.target_player_guid,
                is_own_profile: false,
                can_edit: false,
                can_friend: true,
            };
            let mut ownership_buffer = Vec::new();
            ownership_packet.serialize(&mut ownership_buffer);
            packets.extend(ownership_buffer);
            debug!("[PACKET] Sent ProfileOwnershipPacket: own_profile=false, can_edit=false, can_friend=true");
        }
        8 => {
            debug!("[PACKET] Profile update request from player {}", sender);

            let profile_response = ProfileResponse {
                sub_type: profile_request.sub_type,
                player_guid: profile_request.target_player_guid,
                status: 1,
            };
            packets.extend(GamePacket::serialize(&profile_response));
            debug!("[PACKET] Profile update response sent");
        }
        _ => {
            debug!(
                "[PACKET] Unknown ProfileRequest sub_type: {}",
                profile_request.sub_type
            );
            return create_profile_error_response(profile_request.sub_type);
        }
    }

    packets
}

fn create_profile_error_response(sub_type: u32) -> Vec<u8> {
    let error_response = ProfileResponse {
        sub_type,
        player_guid: 0,
        status: 0,
    };
    GamePacket::serialize(&error_response)
}

pub fn send_initial_profile_packets(
    server: &GameServer,
    sender: u32,
    player_data: &crate::database::repositories::player::PlayerData,
) -> Vec<u8> {
    debug!(
        "[PACKET] Sending initial profile packets for player {}",
        player_data.guid
    );

    let mut packets = Vec::new();

    let profile_config = server.profile_config();
    let profile_data = create_profile_data_from_config(profile_config, player_data, true);

    let set_profile_packet = CommandPacketSetProfile {
        player_guid: player_data.guid as u32,
        profile_data: profile_data.clone(),
    };
    let mut packet_buffer = Vec::new();
    set_profile_packet.serialize(&mut packet_buffer);
    packets.extend(packet_buffer);
    debug!("[PACKET] Sent initial CommandPacketSetProfile during login");

    let ownership_packet = ProfileOwnershipPacket {
        viewing_player_guid: sender,
        profile_owner_guid: player_data.guid as u32,
        is_own_profile: true,
        can_edit: true,
        can_friend: false,
    };
    let mut ownership_buffer = Vec::new();
    ownership_packet.serialize(&mut ownership_buffer);
    packets.extend(ownership_buffer);
    debug!("[PACKET] Sent initial ProfileOwnershipPacket during login");

    let experience_packet = ClientUpdatePacketUpdateProfileExperience {
        player_guid: player_data.guid as u32,
        experience: 1000,
        level: 1,
    };
    let mut experience_buffer = Vec::new();
    experience_packet.serialize(&mut experience_buffer);
    packets.extend(experience_buffer);
    debug!("[PACKET] Sent initial ProfileExperienceUpdate during login");

    packets
}

fn create_ui_state_override_packets(sender: u32, player_guid: u32) -> Vec<u8> {
    use crate::game_server::packets::ui_manipulation::{
        ProfileWindowCommandPacket, UIDirectCommandPacket, UIProfileStatePacket,
    };

    let mut packets = Vec::new();

    let ui_state = UIProfileStatePacket {
        player_id: player_guid,
        is_own_profile: true,
        force_edit_mode: true,
    };
    let mut state_buffer = Vec::new();
    ui_state.serialize(&mut state_buffer);
    packets.extend(state_buffer);
    debug!("Sent UIProfileStatePacket to force edit mode");

    let profile_cmd = ProfileWindowCommandPacket {
        command_type: 0x01,
        target_window: "ProfileWindow".to_string(),
        parameters: vec![1],
    };
    let mut cmd_buffer = Vec::new();
    profile_cmd.serialize(&mut cmd_buffer);
    packets.extend(cmd_buffer);
    debug!("Sent ProfileWindowCommandPacket with SetEditMode");

    let hide_button_cmd = UIDirectCommandPacket {
        command: "ProfileWindow.mcAddFriend.visible".to_string(),
        parameters: vec!["false".to_string()],
    };
    let mut hide_buffer = Vec::new();
    hide_button_cmd.serialize(&mut hide_buffer);
    packets.extend(hide_buffer);
    debug!("Sent UIDirectCommandPacket to hide ADD FRIEND button");

    let guid_context = crate::game_server::packets::ui_manipulation::PlayerGuidContextPacket {
        sender_id: sender,
        player_guid: player_guid,
        is_current_player: true,
    };
    let mut context_buffer = Vec::new();
    guid_context.serialize(&mut context_buffer);
    packets.extend(context_buffer);
    debug!("PHASE 1.5: Sent PlayerGuidContextPacket to establish player identity");

    let mini_data = crate::game_server::packets::ui_manipulation::MiniPlayerData {
        player_guid: player_guid as u64,
        account_guid: player_guid as u64,
    };
    let mut mini_buffer = Vec::new();
    mini_data.serialize(&mut mini_buffer);
    packets.extend(mini_buffer);
    debug!(
        "PHASE 1.5: Sent MiniPlayerData with player GUID {} like CharacterWindow uses",
        player_guid
    );

    packets
}

pub fn handle_social_packet(
    _server: &GameServer,
    sender: u32,
    packet_type: SocialPacketType,
    target_player_guid: u32,
    social_data: Vec<u8>,
) -> Vec<u8> {
    debug!(
        "[PACKET] Social packet received: {:?} from {} to {}",
        packet_type, sender, target_player_guid
    );

    let social_packet = BaseSocialPacket {
        packet_type,
        source_player_guid: sender,
        target_player_guid,
        social_data,
    };

    let mut buffer = Vec::new();
    social_packet.serialize(&mut buffer);
    buffer
}

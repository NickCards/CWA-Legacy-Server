use crate::game_server::handlers::authentication::{
    AuthError, AuthenticationHandler, ClientInfo, ProfileOperation, ValidatedSession,
};
use crate::game_server::packets::profile::MySocialProfileSchemaPacket;
use std::collections::HashMap;

pub struct SessionValidator {
    auth_handler: AuthenticationHandler,

    client_sessions: std::sync::RwLock<HashMap<u32, ClientInfo>>,
}

impl SessionValidator {
    pub fn new(development_mode: bool) -> Self {
        Self {
            auth_handler: AuthenticationHandler::new(development_mode),
            client_sessions: std::sync::RwLock::new(HashMap::new()),
        }
    }

    pub fn register_client(
        &self,
        sender: u32,
        client_info: ClientInfo,
        player_guid: u64,
    ) -> Result<ValidatedSession, AuthError> {
        crate::debug!("REGISTER_CLIENT called:");
        crate::debug!("   - Sender: {}", sender);
        crate::debug!("   - Player GUID: {}", player_guid);
        crate::debug!("   - CAS Session ID: {}", client_info.cas_session_id);
        crate::debug!("   - Ticket: {}", client_info.ticket);

        let session_data = self
            .auth_handler
            .create_session(client_info.clone(), player_guid)?;

        crate::debug!("Created session data:");
        crate::debug!("   - Session Player GUID: {}", session_data.player_guid);
        crate::debug!("   - Session CAS ID: {}", session_data.cas_session_id);
        crate::debug!("   - Session valid: {}", session_data.is_valid);

        let mut client_sessions = self.client_sessions.write().unwrap();
        client_sessions.insert(sender, client_info.clone());
        drop(client_sessions);

        crate::debug!("Stored client session for sender {}", sender);

        Ok(ValidatedSession {
            session_data,
            client_info,
        })
    }

    pub fn validate_client_session(&self, sender: u32) -> Result<ValidatedSession, AuthError> {
        crate::debug!("VALIDATE_CLIENT_SESSION called for sender: {}", sender);

        let client_sessions = self.client_sessions.read().unwrap();
        let client_info = client_sessions
            .get(&sender)
            .ok_or_else(|| {
                crate::debug!("Client not registered for sender: {}", sender);
                crate::debug!(
                    "   - Registered senders: {:?}",
                    client_sessions.keys().collect::<Vec<_>>()
                );
                AuthError::InvalidSession
            })?
            .clone();
        drop(client_sessions);

        crate::debug!("Found client info for sender {}:", sender);
        crate::debug!("   - CAS Session ID: {}", client_info.cas_session_id);

        let session_data = self
            .auth_handler
            .validate_session(&client_info.cas_session_id)
            .map_err(|e| {
                crate::debug!(
                    "Session validation failed for CAS ID {}: {:?}",
                    client_info.cas_session_id,
                    e
                );
                e
            })?;

        crate::debug!("Session validated for sender {}:", sender);
        crate::debug!("   - Session Player GUID: {}", session_data.player_guid);
        crate::debug!("   - Session valid: {}", session_data.is_valid);

        self.auth_handler
            .update_session_activity(&client_info.cas_session_id)?;

        Ok(ValidatedSession {
            session_data,
            client_info,
        })
    }

    pub fn check_profile_permission(
        &self,
        sender: u32,
        target_player_guid: u64,
        operation: ProfileOperation,
    ) -> Result<bool, AuthError> {
        let validated_session = self.validate_client_session(sender)?;

        Ok(self.auth_handler.check_profile_permission(
            &validated_session.session_data,
            target_player_guid,
            operation,
        ))
    }

    pub fn validate_profile_edit_permissions(
        &self,
        sender: u32,
        target_player_guid: u64,
    ) -> Result<ValidatedSession, AuthError> {
        let validated_session = self.validate_client_session(sender)?;

        if !self.auth_handler.check_profile_permission(
            &validated_session.session_data,
            target_player_guid,
            ProfileOperation::EditHero,
        ) {
            return Err(AuthError::InsufficientPermissions);
        }

        Ok(validated_session)
    }

    pub fn validate_profile_view_permissions(
        &self,
        sender: u32,
        target_player_guid: u64,
    ) -> Result<(ValidatedSession, bool), AuthError> {
        crate::debug!("PROFILE VALIDATION DEBUG:");
        crate::debug!("   - Sender: {}", sender);
        crate::debug!("   - Target Player GUID: {}", target_player_guid);

        let validated_session = self.validate_client_session(sender).map_err(|e| {
            crate::debug!("Session validation failed: {:?}", e);
            AuthError::InvalidSession
        })?;

        crate::debug!("Session validated successfully:");
        crate::debug!(
            "   - Session Player GUID: {}",
            validated_session.session_data.player_guid
        );
        crate::debug!(
            "   - Session CAS ID: {}",
            validated_session.session_data.cas_session_id
        );

        let is_own_profile = validated_session.session_data.player_guid == target_player_guid;
        crate::debug!(
            "Profile ownership check: is_own_profile = {} ({} == {})",
            is_own_profile,
            validated_session.session_data.player_guid,
            target_player_guid
        );

        if is_own_profile {
            let can_view = self.auth_handler.check_profile_permission(
                &validated_session.session_data,
                target_player_guid,
                ProfileOperation::ViewOwn,
            );
            if !can_view {
                return Err(AuthError::InsufficientPermissions);
            }
        } else {
            let can_view = self.auth_handler.check_profile_permission(
                &validated_session.session_data,
                target_player_guid,
                ProfileOperation::ViewOther,
            );
            if !can_view {
                return Err(AuthError::InsufficientPermissions);
            }
        }

        Ok((validated_session, is_own_profile))
    }

    pub fn auth_handler(&self) -> &AuthenticationHandler {
        &self.auth_handler
    }

    pub fn unregister_client(&self, sender: u32) {
        let mut client_sessions = self.client_sessions.write().unwrap();

        if let Some(client_info) = client_sessions.remove(&sender) {
            self.auth_handler
                .invalidate_session(&client_info.cas_session_id);
            crate::debug!("Unregistered client session for sender: {}", sender);
        }
    }

    pub fn cleanup_expired_sessions(&self) {
        self.auth_handler.cleanup_expired_sessions();
    }

    pub fn active_session_count(&self) -> usize {
        self.auth_handler.active_session_count()
    }

    pub fn is_client_authenticated(&self, sender: u32) -> bool {
        self.validate_client_session(sender).is_ok()
    }

    pub fn set_profile_editability(
        &self,
        sender: u32,
        target_player_guid: u64,
        profile_packet: &mut MySocialProfileSchemaPacket,
    ) -> Result<(), AuthError> {
        crate::debug!("SET_PROFILE_EDITABILITY called:");
        crate::debug!("   - Sender: {}", sender);
        crate::debug!("   - Target Player GUID: {}", target_player_guid);

        let (validated_session, is_own_profile) =
            self.validate_profile_view_permissions(sender, target_player_guid)?;

        crate::debug!("Session validation results:");
        crate::debug!("   - is_own_profile: {}", is_own_profile);
        crate::debug!(
            "   - can_edit_profile: {}",
            validated_session.can_edit_profile(target_player_guid)
        );

        profile_packet.is_editable =
            is_own_profile && validated_session.can_edit_profile(target_player_guid);

        crate::debug!(
            "FINAL RESULT: Set profile editability for sender {} viewing player {}: editable={}",
            sender,
            target_player_guid,
            profile_packet.is_editable
        );

        Ok(())
    }
}

pub fn parse_connection_command(command: &str) -> Option<ClientInfo> {
    AuthenticationHandler::parse_client_info(command)
}

#[derive(Debug)]
pub enum ProfileValidationResult {
    Authorized {
        session: ValidatedSession,
        is_editable: bool,
    },
    Unauthorized(AuthError),
}

impl ProfileValidationResult {
    pub fn is_authorized(&self) -> bool {
        matches!(self, ProfileValidationResult::Authorized { .. })
    }

    pub fn is_editable(&self) -> bool {
        matches!(
            self,
            ProfileValidationResult::Authorized {
                is_editable: true,
                ..
            }
        )
    }
}

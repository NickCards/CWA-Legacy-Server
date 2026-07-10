use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime};

#[derive(Debug, Clone)]
pub enum AuthError {
    InvalidSession,
    InvalidTicket,
    ExpiredSession,
    InsufficientPermissions,
    InvalidEncryptionKey,
}

impl std::fmt::Display for AuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AuthError::InvalidSession => write!(f, "Invalid session ID"),
            AuthError::InvalidTicket => write!(f, "Invalid ticket"),
            AuthError::ExpiredSession => write!(f, "Session has expired"),
            AuthError::InsufficientPermissions => write!(f, "Insufficient permissions"),
            AuthError::InvalidEncryptionKey => write!(f, "Invalid encryption key"),
        }
    }
}

impl std::error::Error for AuthError {}

#[derive(Debug, Clone)]
pub struct ClientInfo {
    pub cas_session_id: String,
    pub ticket: String,
    pub encryption_key: String,
    pub live_gamer: bool,
    pub country: String,
    pub locale: u8,
    pub loading_screen_id: i32,
}

#[derive(Debug, Clone)]
pub struct SessionData {
    pub cas_session_id: String,
    pub player_guid: u64,
    pub ticket: String,
    pub created_at: SystemTime,
    pub last_activity: SystemTime,
    pub is_valid: bool,
    pub permissions: Vec<Permission>,
    pub environment_mode: EnvironmentMode,
}

#[derive(Debug, Clone)]
pub struct TicketData {
    pub ticket: String,
    pub player_guid: u64,
    pub issued_at: SystemTime,
    pub expires_at: SystemTime,
    pub environment_mode: EnvironmentMode,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Permission {
    ViewOwnProfile,
    EditOwnProfile,
    ViewOtherProfiles,
    ViewMinigameScores,
    EditCharacterData,
    AccessHousing,
    AccessStore,
    AccessChat,
}

#[derive(Debug, Clone, PartialEq)]
pub enum EnvironmentMode {
    Development,
    Production,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ProfileOperation {
    ViewOwn,
    ViewOther,
    EditHero,
    EditQuote,
    EditHobby,
    EditEquipment,
}

#[derive(Debug)]
pub struct AuthenticationHandler {
    sessions: Arc<RwLock<HashMap<String, SessionData>>>,

    tickets: Arc<RwLock<HashMap<String, TicketData>>>,

    session_timeout: Duration,

    development_mode: bool,
}

impl AuthenticationHandler {
    pub fn new(development_mode: bool) -> Self {
        Self {
            sessions: Arc::new(RwLock::new(HashMap::new())),
            tickets: Arc::new(RwLock::new(HashMap::new())),
            session_timeout: Duration::from_secs(3600),
            development_mode,
        }
    }

    pub fn validate_session(&self, session_id: &str) -> Result<SessionData, AuthError> {
        let sessions = self.sessions.read().unwrap();
        let session = sessions
            .get(session_id)
            .ok_or(AuthError::InvalidSession)?
            .clone();

        if session.last_activity.elapsed().unwrap_or(Duration::MAX) > self.session_timeout {
            drop(sessions);
            self.invalidate_session(session_id);
            return Err(AuthError::ExpiredSession);
        }

        if !session.is_valid {
            return Err(AuthError::InvalidSession);
        }

        Ok(session)
    }

    pub fn validate_ticket(&self, ticket: &str) -> Result<TicketData, AuthError> {
        if self.development_mode {
            return Ok(TicketData {
                ticket: ticket.to_string(),
                player_guid: 0,
                issued_at: SystemTime::now(),
                expires_at: SystemTime::now() + Duration::from_secs(86400),
                environment_mode: EnvironmentMode::Development,
            });
        }

        let tickets = self.tickets.read().unwrap();
        let ticket_data = tickets.get(ticket).ok_or(AuthError::InvalidTicket)?.clone();

        if SystemTime::now() > ticket_data.expires_at {
            return Err(AuthError::ExpiredSession);
        }

        Ok(ticket_data)
    }

    pub fn validate_ticket_for_player(
        &self,
        ticket: &str,
        player_guid: u64,
    ) -> Result<TicketData, AuthError> {
        if self.development_mode {
            return Ok(TicketData {
                ticket: ticket.to_string(),
                player_guid,
                issued_at: SystemTime::now(),
                expires_at: SystemTime::now() + Duration::from_secs(86400),
                environment_mode: EnvironmentMode::Development,
            });
        }

        self.validate_ticket(ticket)
    }

    pub fn create_session(
        &self,
        client_info: ClientInfo,
        player_guid: u64,
    ) -> Result<SessionData, AuthError> {
        let ticket_data = self.validate_ticket_for_player(&client_info.ticket, player_guid)?;

        if !self.development_mode && ticket_data.player_guid != player_guid {
            crate::info!(
                "Ticket GUID mismatch: ticket={} player={}",
                ticket_data.player_guid,
                player_guid
            );
            return Err(AuthError::InvalidTicket);
        }

        let environment_mode = if client_info.live_gamer {
            EnvironmentMode::Production
        } else {
            EnvironmentMode::Development
        };

        let permissions = self.get_default_permissions(&environment_mode);

        let session = SessionData {
            cas_session_id: client_info.cas_session_id.clone(),
            player_guid,
            ticket: client_info.ticket.clone(),
            created_at: SystemTime::now(),
            last_activity: SystemTime::now(),
            is_valid: true,
            permissions,
            environment_mode,
        };

        let mut sessions = self.sessions.write().unwrap();
        sessions.insert(client_info.cas_session_id.clone(), session.clone());
        drop(sessions);

        crate::debug!(
            "Created authentication session for player GUID {} with CasSessionId: {}",
            player_guid,
            client_info.cas_session_id
        );

        Ok(session)
    }

    pub fn update_session_activity(&self, session_id: &str) -> Result<(), AuthError> {
        let mut sessions = self.sessions.write().unwrap();
        if let Some(session) = sessions.get_mut(session_id) {
            session.last_activity = SystemTime::now();
            Ok(())
        } else {
            Err(AuthError::InvalidSession)
        }
    }

    pub fn invalidate_session(&self, session_id: &str) {
        let mut sessions = self.sessions.write().unwrap();
        sessions.remove(session_id);
    }

    pub fn has_permission(&self, session: &SessionData, permission: Permission) -> bool {
        session.permissions.contains(&permission)
    }

    pub fn check_profile_permission(
        &self,
        session: &SessionData,
        target_player_guid: u64,
        operation: ProfileOperation,
    ) -> bool {
        match operation {
            ProfileOperation::ViewOwn => {
                session.player_guid == target_player_guid
                    && self.has_permission(session, Permission::ViewOwnProfile)
            }
            ProfileOperation::ViewOther => {
                self.has_permission(session, Permission::ViewOtherProfiles)
            }
            ProfileOperation::EditHero
            | ProfileOperation::EditQuote
            | ProfileOperation::EditHobby
            | ProfileOperation::EditEquipment => {
                session.player_guid == target_player_guid
                    && session.is_valid
                    && self.has_permission(session, Permission::EditOwnProfile)
            }
        }
    }

    fn get_default_permissions(&self, mode: &EnvironmentMode) -> Vec<Permission> {
        match mode {
            EnvironmentMode::Development => vec![
                Permission::ViewOwnProfile,
                Permission::EditOwnProfile,
                Permission::ViewOtherProfiles,
                Permission::ViewMinigameScores,
                Permission::EditCharacterData,
                Permission::AccessHousing,
                Permission::AccessStore,
                Permission::AccessChat,
            ],
            EnvironmentMode::Production => vec![
                Permission::ViewOwnProfile,
                Permission::EditOwnProfile,
                Permission::ViewOtherProfiles,
                Permission::ViewMinigameScores,
                Permission::AccessHousing,
                Permission::AccessStore,
                Permission::AccessChat,
            ],
        }
    }

    pub fn validate_encryption_key(&self, key: &str) -> bool {
        if self.development_mode {
            key == "dev_key" || key.starts_with("dev_")
        } else {
            !key.is_empty()
        }
    }

    pub fn parse_client_info(connection_params: &str) -> Option<ClientInfo> {
        let _guid: Option<String> = None;
        let mut ticket = None;
        let mut cas_session_id = None;
        let mut encryption_key = None;
        let mut live_gamer = false;
        let mut country = "US".to_string();
        let mut locale = 8;
        let mut loading_screen_id = -1;

        for param in connection_params.split_whitespace() {
            if let Some((key, value)) = param.split_once('=') {
                match key {
                    "Ticket" => ticket = Some(value.to_string()),
                    "CasSessionId" => cas_session_id = Some(value.to_string()),
                    "key" => encryption_key = Some(value.to_string()),
                    "LiveGamer" => live_gamer = value == "1",
                    "Country" => country = value.to_string(),
                    "Internationalization:Locale" => {
                        if let Ok(l) = value.parse() {
                            locale = l;
                        }
                    }
                    "LoadingScreenId" => {
                        if let Ok(id) = value.parse() {
                            loading_screen_id = id;
                        }
                    }
                    _ => {}
                }
            }
        }

        if let (Some(ticket), Some(cas_session_id), Some(encryption_key)) =
            (ticket, cas_session_id, encryption_key)
        {
            Some(ClientInfo {
                cas_session_id,
                ticket,
                encryption_key,
                live_gamer,
                country,
                locale,
                loading_screen_id,
            })
        } else {
            None
        }
    }

    pub fn cleanup_expired_sessions(&self) {
        let mut sessions = self.sessions.write().unwrap();
        let _now = SystemTime::now();

        sessions.retain(|session_id, session| {
            let is_expired = session
                .last_activity
                .elapsed()
                .map(|elapsed| elapsed > self.session_timeout)
                .unwrap_or(true);

            if is_expired {
                crate::debug!("Cleaning up expired session: {}", session_id);
                false
            } else {
                true
            }
        });
    }

    pub fn active_session_count(&self) -> usize {
        self.sessions.read().unwrap().len()
    }

    pub fn is_development_mode(&self) -> bool {
        self.development_mode
    }
}

#[derive(Debug, Clone)]
pub struct ValidatedSession {
    pub session_data: SessionData,
    pub client_info: ClientInfo,
}

impl ValidatedSession {
    pub fn player_guid(&self) -> u64 {
        self.session_data.player_guid
    }

    pub fn is_valid(&self) -> bool {
        self.session_data.is_valid
    }

    pub fn can_edit_profile(&self, target_player_guid: u64) -> bool {
        self.session_data.player_guid == target_player_guid && self.session_data.is_valid
    }
}

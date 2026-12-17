//! What a real iPhone or iPad still needs before the helper can run on it. Reading these facts
//! never builds or starts the helper.

use crate::devicectl::list_devices;
use crate::runner::{DevTeam, development_teams, helper_is_built, saved_team};

/// Which team signs the helper, as far as it can be told without asking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TeamState {
    Chosen(String),
    /// More than one could: the person picks.
    Several(Vec<DevTeam>),
    Missing,
}

/// How far the setup of one real device has come. The last step (the device trusts the
/// developer) is not here: iOS only tells when the helper is started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupFacts {
    pub paired: bool,
    /// Connected, with the address Orbit reaches it at.
    pub connected: bool,
    pub developer_mode: bool,
    pub team: TeamState,
    pub helper_built: bool,
    /// Every team that could sign, when the choice is made in Orbit (not by `ORBIT_IOS_TEAM`).
    pub teams: Vec<DevTeam>,
}

/// `ORBIT_IOS_TEAM` first, then the saved choice while its certificate is still on this Mac,
/// then the only team there is.
pub fn team_state(env: Option<&str>, saved: Option<&str>, teams: &[DevTeam]) -> TeamState {
    if let Some(t) = env.map(str::trim).filter(|t| !t.is_empty()) {
        return TeamState::Chosen(t.to_string());
    }
    if let Some(t) = saved.filter(|s| teams.iter().any(|t| t.id == *s)) {
        return TeamState::Chosen(t.to_string());
    }
    match teams {
        [] => TeamState::Missing,
        [t] => TeamState::Chosen(t.id.clone()),
        many => TeamState::Several(many.to_vec()),
    }
}

/// [`team_state`] for this Mac.
pub(crate) async fn this_macs_team() -> TeamState {
    let env = std::env::var("ORBIT_IOS_TEAM").ok();
    team_state(env.as_deref(), saved_team().as_deref(), &development_teams().await)
}

/// Read how far the setup of the device `udid` has come.
pub async fn setup_facts(udid: &str) -> Result<SetupFacts, String> {
    let (devices, teams) = tokio::join!(list_devices(), development_teams());
    let env = std::env::var("ORBIT_IOS_TEAM").ok().filter(|t| !t.trim().is_empty());
    let team = team_state(env.as_deref(), saved_team().as_deref(), &teams);
    let devices = devices.map_err(|e| format!("the connected devices could not be read: {e}"))?;
    let device = devices.into_iter().find(|d| d.udid == udid).ok_or_else(|| {
        format!("this Mac no longer sees the device {udid}: connect it with a cable, unlock it, then retry")
    })?;
    let helper_built = match &team {
        TeamState::Chosen(t) => helper_is_built(udid, t).await,
        _ => false,
    };
    Ok(SetupFacts {
        paired: device.paired,
        connected: device.connected && device.tunnel_ip.is_some(),
        developer_mode: device.developer_mode,
        team,
        helper_built,
        teams: if env.is_some() { Vec::new() } else { teams },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn team(id: &str) -> DevTeam {
        DevTeam { id: id.into(), organization: format!("Org {id}") }
    }

    #[test]
    fn the_environment_wins() {
        let s = team_state(Some(" ENVTEAM001 "), Some("TEAMA00001"), &[team("TEAMA00001")]);
        assert_eq!(s, TeamState::Chosen("ENVTEAM001".into()));
        // An empty variable is the same as none.
        assert_eq!(team_state(Some(" "), None, &[team("TEAMA00001")]), TeamState::Chosen("TEAMA00001".into()));
    }

    #[test]
    fn a_saved_team_counts_only_with_its_certificate() {
        let (a, b) = (team("TEAMA00001"), team("TEAMB00002"));
        let both = [a.clone(), b.clone()];
        assert_eq!(team_state(None, Some("TEAMB00002"), &both), TeamState::Chosen("TEAMB00002".into()));
        assert_eq!(team_state(None, Some("GONE000003"), &both), TeamState::Several(both.to_vec()));
        assert_eq!(team_state(None, Some("GONE000003"), &[a]), TeamState::Chosen("TEAMA00001".into()));
        assert_eq!(team_state(None, Some("GONE000003"), &[]), TeamState::Missing);
    }

    #[test]
    fn one_team_needs_no_choice() {
        assert_eq!(team_state(None, None, &[team("TEAMA00001")]), TeamState::Chosen("TEAMA00001".into()));
        assert_eq!(team_state(None, None, &[]), TeamState::Missing);
    }
}

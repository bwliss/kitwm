//! Password authentication for the emergency lock screen.

const PAM_SERVICE: &str = "login";

#[must_use]
pub fn current_user() -> String {
    systematics::pam::current_user()
}

pub fn authenticate(username: &str, password: &str) -> Result<(), String> {
    match systematics::pam::authenticate(PAM_SERVICE, username, password) {
        systematics::pam::PamOutcome::Success => Ok(()),
        systematics::pam::PamOutcome::Failed => Err("Authentication failure".into()),
        systematics::pam::PamOutcome::Error(message) => Err(message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_username_without_calling_pam() {
        assert!(authenticate("bad\0user", "secret").is_err());
    }

    #[test]
    fn current_user_is_non_empty() {
        assert!(!current_user().is_empty());
    }

    #[test]
    fn rejects_nul_passwords() {
        assert!(authenticate("miles", "bad\0password").is_err());
    }
}

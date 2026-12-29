//! SSH failures that happen before anything runs on the worker.
use crate::{L10n, Language};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SshFailure {
    /// A refused system call on this computer.
    Sandbox,
    Unresolved,
    UnknownKey,
    ChangedKey,
    Login,
    NoAnswer,
}

impl SshFailure {
    /// Recognizes only the messages of the SSH client about a connection it could not open.
    pub fn find(stderr: &str) -> Option<Self> {
        let text = stderr.to_lowercase();
        let has = |needle: &str| text.contains(needle);
        if has("permission denied (") {
            // The list of login methods follows. A refused system call has no such list.
            Some(Self::Login)
        } else if has("operation not permitted")
            || has("permission denied")
                && ["connect", "resolve", "socket", "control"]
                    .into_iter()
                    .any(has)
        {
            Some(Self::Sandbox)
        } else if has("nodename nor servname") || has("could not resolve hostname") {
            Some(Self::Unresolved)
        } else if has("remote host identification has changed") {
            Some(Self::ChangedKey)
        } else if has("host key verification failed") {
            Some(Self::UnknownKey)
        } else if has("ssh: connect to host ") {
            Some(Self::NoAnswer)
        } else {
            None
        }
    }

    /// A few words for a list of refused workers.
    pub fn reason(self) -> &'static str {
        match self {
            Self::Sandbox => "ssh blocked locally",
            Self::Unresolved => "name does not resolve",
            Self::UnknownKey => "SSH key not confirmed yet",
            Self::ChangedKey => "SSH key changed",
            Self::Login => "SSH login refused",
            Self::NoAnswer => "no answer",
        }
    }

    /// The next step for a person. `ssh` is the address from the catalog.
    pub fn advice(self, ssh: &str, lang: Language) -> String {
        let (ru, en) = match self {
            Self::Sandbox => (
                "Песочница на этом компьютере не даёт открыть SSH. Повторите команду с доступом к сети.".into(),
                "The sandbox on this computer blocks SSH. Repeat the command with network access.".into(),
            ),
            Self::Unresolved => (
                format!("SSH не знает адреса {ssh}. Проверьте написание, файл ~/.ssh/config и сеть."),
                format!("SSH does not know the address {ssh}. Check the spelling, ~/.ssh/config and the network."),
            ),
            Self::UnknownKey => (
                format!("Этот компьютер ещё не подключался к {ssh}. Один раз выполните «ssh {ssh}», сверьте ключ и ответьте yes."),
                format!("This computer has never connected to {ssh}. Run `ssh {ssh}` once, compare the key and answer yes."),
            ),
            Self::ChangedKey => (
                format!("Ключ SSH машины {ssh} изменился. Выясните причину, прежде чем подключаться."),
                format!("The SSH key of {ssh} has changed. Find out why before you connect."),
            ),
            Self::Login => (
                format!("{ssh} не принимает вход по ключу. Проверьте имя пользователя и один раз выполните «ssh-copy-id {ssh}»."),
                format!("{ssh} refuses the SSH key. Check the user name and run `ssh-copy-id {ssh}` once."),
            ),
            Self::NoAnswer => (
                format!("{ssh} не отвечает. Проверьте, что машина включена и на ней работает SSH. На Mac включите «Удалённый вход»."),
                format!("{ssh} does not answer. Check that the machine is on and that SSH runs there. On a Mac, turn on Remote Login."),
            ),
        };
        match lang {
            Language::Ru => ru,
            Language::En => en,
        }
    }
}

/// Nothing ran on the worker. Holds the advice for a person and the line of SSH that led to it.
#[derive(Debug)]
pub struct NotConnected {
    failure: SshFailure,
    ssh: String,
    detail: String,
}

impl NotConnected {
    /// After any other message the worker can have received the command.
    pub fn new(ssh: &str, stderr: &str) -> Option<Self> {
        // A shared connection can break after the worker received the command. SSH then
        // dials again, and the second error says nothing about the first attempt.
        if stderr.contains("mux_client") {
            return None;
        }
        let failure = SshFailure::find(stderr)?;
        let line = stderr
            .lines()
            .map(str::trim)
            .find(|line| SshFailure::find(line) == Some(failure))
            .unwrap_or_default();
        Some(Self {
            failure,
            ssh: ssh.into(),
            detail: line.chars().take(200).collect(),
        })
    }

    pub fn message(&self, lang: Language) -> String {
        let advice = self.failure.advice(&self.ssh, lang);
        let source = L10n::pick(lang, "Ответ SSH", "SSH said");
        format!("{advice} {source}: {}", self.detail)
    }
}

impl std::fmt::Display for NotConnected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message(Language::En))
    }
}

impl std::error::Error for NotConnected {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_connection_that_never_opened_counts() {
        for (stderr, expected) in [
            (
                "ssh: Could not resolve hostname box: nodename nor servname provided, or not known",
                SshFailure::Unresolved,
            ),
            (
                "ssh: Could not resolve hostname box: Operation not permitted",
                SshFailure::Sandbox,
            ),
            (
                "ssh: connect to host box port 22: Permission denied",
                SshFailure::Sandbox,
            ),
            (
                "No ED25519 host key is known for box and you have requested strict checking.\nHost key verification failed.",
                SshFailure::UnknownKey,
            ),
            (
                "@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @\nHost key verification failed.",
                SshFailure::ChangedKey,
            ),
            // The name of the machine must not look like a refused system call.
            (
                "Welcome\ndev@control-connect: Permission denied (publickey,password).",
                SshFailure::Login,
            ),
            (
                "ssh: connect to host 192.0.2.1 port 22: Operation timed out",
                SshFailure::NoAnswer,
            ),
            (
                "ssh: connect to host box port 22: Connection refused",
                SshFailure::NoAnswer,
            ),
        ] {
            assert_eq!(SshFailure::find(stderr), Some(expected), "{stderr}");
        }
        for stderr in [
            "",
            "Connection to box closed by remote host.",
            "client_loop: send disconnect: Broken pipe",
            "Timeout, server box not responding.",
            "sh: ./job: Permission denied",
            "FLEET_BUSY: slots full (2/2)",
        ] {
            assert_eq!(SshFailure::find(stderr), None, "{stderr}");
        }
        let shared = "mux_client_request_session: read from master failed: Broken pipe\n\
                      ssh: connect to host box port 22: Connection refused";
        assert!(NotConnected::new("box", shared).is_none());
    }

    #[test]
    fn the_message_names_the_next_step_and_quotes_only_the_ssh_line() {
        let stderr = "Company banner\ndev@box: Permission denied (publickey).\n";
        let failure = NotConnected::new("dev@box", stderr).unwrap();
        let en = failure.to_string();
        assert!(en.contains("ssh-copy-id dev@box"), "{en}");
        assert!(en.ends_with("SSH said: dev@box: Permission denied (publickey)."));
        assert!(!en.contains("banner"), "{en}");
        let ru = failure.message(Language::Ru);
        assert!(ru.contains("ssh-copy-id dev@box") && ru.contains("Ответ SSH"));
        // A changed key can mean an attack, so no message suggests to accept it.
        let changed = SshFailure::ChangedKey.advice("box", Language::En);
        assert!(!changed.contains("yes"), "{changed}");
    }
}

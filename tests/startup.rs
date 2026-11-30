use std::process::Command;

/// Without a valid config, startup creates the examples and the default agent's profile (if
/// missing) and exits with an error that says what to set up.
#[test]
fn missing_config_creates_examples_and_fails() {
    let dir = std::env::temp_dir().join(format!("agent_startup_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_agent")).current_dir(&dir).output().unwrap();
    let env_example = std::fs::read_to_string(dir.join(".env.example"));
    let settings_example = std::fs::read_to_string(dir.join("settings.example.json"));
    let profile = std::fs::read_to_string(dir.join("agents/default/AGENT.md"));
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!out.status.success(), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stdout).contains("the agent default has no model"), "{out:?}");
    assert!(env_example.unwrap().contains("OPENAI_API_KEY="));
    assert!(settings_example.unwrap().contains("\"connections\""));
    assert!(profile.unwrap().contains("name: default"));
}

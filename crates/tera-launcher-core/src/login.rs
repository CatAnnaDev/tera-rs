use serde_json::Value;

pub struct Session {
    pub user_no: i64,
    pub auth_key: String,
    pub user_name: String,
    pub character_count: String,
}

pub struct ServerEntry {
    pub id: i32,
    pub name: String,
    pub address: String,
    pub port: u16,
}

pub fn login(base: &str, user: &str, password: &str) -> Result<Session, String> {
    let url = format!("{}/tera/LauncherLoginAction", base.trim_end_matches('/'));
    let form = format!("login={}&password={}", encode(user), encode(password));
    let mut response = ureq::post(&url)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .send(form.as_bytes())
        .map_err(|error| format!("login request failed: {error}"))?;
    let body: Value = response
        .body_mut()
        .read_json()
        .map_err(|error| format!("login response is not json: {error}"))?;
    let accepted = body.get("Return").and_then(Value::as_bool) == Some(true)
        && body.get("Msg").and_then(Value::as_str) == Some("success");
    if !accepted {
        let reason = body
            .get("Msg")
            .and_then(Value::as_str)
            .unwrap_or("login rejected");
        return Err(format!("login refused: {reason}"));
    }
    let user_no = body.get("UserNo").and_then(Value::as_i64).unwrap_or(0);
    let auth_key = text(body.get("AuthKey"));
    if user_no < 1 || auth_key.is_empty() {
        return Err("login response missing UserNo or AuthKey".into());
    }
    Ok(Session {
        user_no,
        auth_key,
        user_name: text(body.get("UserName")),
        character_count: text(body.get("CharacterCount")),
    })
}

pub fn server_list(base: &str) -> Result<Vec<ServerEntry>, String> {
    let url = format!("{}/tera/ServerList.json?lang=en&sort=3", base.trim_end_matches('/'));
    let mut response = ureq::get(&url)
        .call()
        .map_err(|error| format!("serverlist request failed: {error}"))?;
    let body: Value = response
        .body_mut()
        .read_json()
        .map_err(|error| format!("serverlist response is not json: {error}"))?;
    let servers = body
        .get("servers")
        .and_then(Value::as_array)
        .ok_or("serverlist has no servers field")?;
    let mut entries = Vec::with_capacity(servers.len());
    for server in servers {
        let address = text(server.get("address"));
        let port = server.get("port").and_then(Value::as_i64).unwrap_or(0);
        if address.is_empty() || !(1..=65535).contains(&port) {
            continue;
        }
        entries.push(ServerEntry {
            id: server.get("id").and_then(Value::as_i64).unwrap_or(0) as i32,
            name: text(server.get("name")),
            address,
            port: port as u16,
        });
    }
    Ok(entries)
}

fn text(node: Option<&Value>) -> String {
    match node {
        Some(Value::String(value)) => value.clone(),
        Some(Value::Number(value)) => value.to_string(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

fn encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

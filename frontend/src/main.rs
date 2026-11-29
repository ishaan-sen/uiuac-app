#![allow(unused_variables)]
#![allow(dead_code)]

use serde::Serialize;

const API_BASE_URL: &str = "http://localhost:3000/api";

struct App {
    state: AppState,
    signon_key: Option<String>,
    profile: Option<String>,
    target: Target,
    code: String,
    compiled: Result<String, OutputErr>,
}
impl Default for App {
    fn default() -> Self {
        Self {
            state: Default::default(),
            signon_key: Default::default(),
            profile: Default::default(),
            target: Default::default(),
            code: Default::default(),
            compiled: Err(OutputErr::NoCode),
        }
    }
}
impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let mut fonts = egui::FontDefinitions::default();
        fonts.font_data.insert(
            "Uiua386".into(),
            egui::FontData::from_static(include_bytes!("../assets/Uiua386Color.ttf")).into(),
        );
        fonts
            .families
            .entry(egui::FontFamily::Monospace)
            .or_default()
            .insert(0, "Uiua386".into());
        cc.egui_ctx.set_fonts(fonts);
        Self::default()
    }
}
impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let mut next_state: Option<AppState> = None;

        match &mut self.state {
            AppState::Explorer => {
                egui::Panel::top("settings_and_profile").show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut self.target, Target::Interpreter, "Interpreted");
                        ui.selectable_value(&mut self.target, Target::Uasm, "Uasm");
                        ui.selectable_value(&mut self.target, Target::Uir, "UIR");
                        ui.selectable_value(&mut self.target, Target::Tir, "TIR");
                        if ui.button("Compile").clicked() {
                            let agent = ureq::Agent::config_builder()
                                .http_status_as_error(false)
                                .build()
                                .new_agent();
                            let mut response = agent
                                .post(API_BASE_URL.to_owned() + "/compile")
                                .header("content-type", "application/json")
                                .send_json(CompileRequest::new(
                                    self.code.clone(),
                                    self.target.clone(),
                                ))
                                .unwrap();
                            self.compiled = match response.status().as_u16() {
                                x @ 200..=299 => response
                                    .body_mut()
                                    .read_to_string()
                                    .map_err(OutputErr::ReqErr),
                                422 => Err(OutputErr::Compiler(
                                    response.body_mut().read_to_string().unwrap(),
                                )),
                                x => Err(OutputErr::ReqErr(ureq::Error::StatusCode(x))),
                            }
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            match &self.profile {
                                Some(name) => {
                                    ui.button(name);
                                    if ui.button("Log out").clicked() {
                                        do_logout(self.signon_key.clone().unwrap());
                                    }
                                    if ui.button("Log out all sessions").clicked() {
                                        do_logout_all(self.signon_key.clone().unwrap());
                                    }
                                }
                                None => {
                                    if ui.button("Register").clicked() {
                                        next_state = Some(AppState::Register {
                                            username: String::new(),
                                            password: String::new(),
                                            password_confirm: String::new(),
                                            error: None,
                                        });
                                    }

                                    if ui.button("Sign in").clicked() {
                                        next_state = Some(AppState::Login {
                                            username: String::new(),
                                            password: String::new(),
                                            error: None,
                                        });
                                    }
                                }
                            }
                        });
                    });
                });
                egui::Panel::right("compiled")
                    .default_size(ui.available_width() / 2.0)
                    .show(ui, |ui| {
                        ui.label("Compiled:");
                        match &mut self.compiled {
                            Ok(output) => {
                                egui::ScrollArea::vertical()
                                    .auto_shrink([false, false])
                                    .show(ui, |ui| {
                                        ui.add_sized(
                                            ui.available_size(),
                                            egui::TextEdit::multiline(output)
                                                .code_editor()
                                                .interactive(false),
                                        )
                                    });
                            }
                            Err(OutputErr::Compiler(err)) => {
                                egui::ScrollArea::vertical()
                                    .auto_shrink([false, false])
                                    .show(ui, |ui| {
                                        ui.add_sized(
                                            ui.available_size(),
                                            egui::TextEdit::multiline(
                                                &mut strip_ansi_escapes::strip_str(err),
                                            )
                                            .code_editor()
                                            .interactive(false),
                                        )
                                    });
                            }
                            Err(err) => {
                                ui.add_sized(
                                    ui.available_size(),
                                    egui::Label::new(format!("{err}")),
                                );
                            }
                        }
                    });
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.label("Code Editor:");
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.add_sized(
                                ui.available_size(),
                                egui::TextEdit::multiline(&mut self.code).code_editor(),
                            )
                        });
                });
            }
            AppState::Login {
                username,
                password,
                error,
            } => {
                let mut submit = false;
                let mut cancel = false;

                egui::CentralPanel::default().show(ui, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.heading("sign in");

                        let user_resp =
                            ui.add(egui::TextEdit::singleline(username).hint_text("Username"));
                        let pass_resp = ui.add(
                            egui::TextEdit::singleline(password)
                                .password(true)
                                .hint_text("Password"),
                        );

                        let enter = (user_resp.lost_focus() || pass_resp.lost_focus())
                            && ui.input(|i| i.key_pressed(egui::Key::Enter));

                        // ui.horizontal(|ui| {
                        if ui.button("Sign in").clicked() || enter {
                            submit = true;
                        }
                        if ui.button("Cancel").clicked() {
                            cancel = true;
                        }
                        // });

                        if let Some(err) = error.as_ref() {
                            ui.colored_label(egui::Color32::RED, err);
                        }
                    });
                });

                if cancel {
                    next_state = Some(AppState::Explorer);
                } else if submit {
                    match do_login(username, password) {
                        Ok(key) => {
                            self.signon_key = key;
                            self.profile = Some(username.clone());
                            next_state = Some(AppState::Explorer);
                        }
                        Err(e) => *error = Some(e),
                    }
                }
            }
            AppState::Register {
                username,
                password,
                password_confirm,
                error,
            } => {
                let mut submit = false;
                let mut cancel = false;

                egui::CentralPanel::default().show(ui, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.heading("Create new account");

                        let user_resp =
                            ui.add(egui::TextEdit::singleline(username).hint_text("Username"));
                        let pass_resp = ui.add(
                            egui::TextEdit::singleline(password)
                                .password(true)
                                .hint_text("Password"),
                        );
                        let pass_conf_resp = ui.add(
                            egui::TextEdit::singleline(password_confirm)
                                .password(true)
                                .hint_text("Confirm password"),
                        );

                        let enter = (user_resp.lost_focus()
                            || pass_resp.lost_focus()
                            || pass_conf_resp.lost_focus())
                            && ui.input(|i| i.key_pressed(egui::Key::Enter));

                        // ui.horizontal(|ui| {
                        if (ui.button("Sign in").clicked() || enter)
                            && (password == password_confirm)
                        {
                            submit = true;
                        }
                        if ui.button("Cancel").clicked() {
                            cancel = true;
                        }
                        // });

                        if let Some(err) = error.as_ref() {
                            ui.colored_label(egui::Color32::RED, err);
                        }
                        if password != password_confirm {
                            ui.colored_label(egui::Color32::RED, "Passwords do not match");
                        }
                    });
                });

                if cancel {
                    next_state = Some(AppState::Explorer);
                } else if submit {
                    match do_register(username, password) {
                        Ok(key) => {
                            // self.signon_key = key;
                            // self.profile = Some(username.clone());
                            next_state = Some(AppState::Explorer);
                        }
                        Err(e) => *error = Some(e),
                    }
                }
            }
            AppState::Profile { snippets } => todo!(),
        }

        if let Some(s) = next_state {
            self.state = s;
        }
    }
}

#[derive(Default)]
enum AppState {
    #[default]
    Explorer,
    Profile {
        snippets: Vec<Snippet>,
    },
    Login {
        username: String,
        password: String,
        error: Option<String>,
    },
    Register {
        username: String,
        password: String,
        password_confirm: String,
        error: Option<String>,
    },
}

#[derive(Default)]
struct Snippet {
    name: String,
    contents: String,
    created_at: String,
    accessed_at: String,
}

#[derive(Default, PartialEq, Serialize, Clone)]
#[serde(rename_all = "snake_case")]
enum Target {
    Interpreter,
    Uasm,
    Uir,
    #[default]
    Tir,
}
// impl ToString for Target {
//     fn to_string(&self) -> String {
//         match self {
//             Target::Interpreter => todo!(),
//             Target::Uasm => "uasm",
//             Target::Uir => "uir",
//             Target::Tir => "tir",
//         }
//         .to_owned()
//     }
// }

#[derive(Serialize, Clone)]
struct CompileRequest {
    code: String,
    emit: Target,
}
impl CompileRequest {
    fn new(code: String, emit: Target) -> Self {
        Self { code, emit }
    }
}

enum OutputErr {
    NoCode,
    ReqErr(ureq::Error),
    Compiler(String),
}
impl std::fmt::Display for OutputErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OutputErr::NoCode => write!(f, "There is no code to show."),
            OutputErr::ReqErr(error) => write!(f, "Request Error: {error}"),
            OutputErr::Compiler(error) => write!(f, "Compiler Error: {error}"),
        }
    }
}

fn main() -> eframe::Result {
    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default(),
        ..Default::default()
    };
    eframe::run_native(
        "Uiuac",
        native_options,
        Box::new(|cc| Ok(Box::new(App::new(cc)))),
    )
}

fn do_login(username: &str, password: &str) -> Result<Option<String>, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .build()
        .into();

    let body = serde_json::json!({
        "username": username,
        "password": password,
    })
    .to_string();

    let mut response = agent
        .post(API_BASE_URL.to_owned() + "/login")
        .header("content-type", "application/json")
        .send(body)
        .map_err(|e| format!("Request error: {e}"))?;

    match response.status().as_u16() {
        200 => {
            let text = response.body_mut().read_to_string().unwrap_or_default();
            let key = serde_json::from_str::<serde_json::Value>(&text)
                .ok()
                .and_then(|v| v.get("cookie")?.as_str().map(str::to_owned));
            Ok(key)
        }
        401 => Err("Invalid credentials".into()),
        x => Err(format!("Server status {x}")),
    }
}

fn do_register(username: &str, password: &str) -> Result<Option<String>, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .build()
        .into();

    let body = serde_json::json!({
        "username": username,
        "password": password,
    })
    .to_string();

    let mut response = agent
        .post(API_BASE_URL.to_owned() + "/register")
        .header("content-type", "application/json")
        .send(body)
        .map_err(|e| format!("Request error: {e}"))?;

    match response.status().as_u16() {
        200 => {
            let text = response.body_mut().read_to_string().unwrap_or_default();
            let key = serde_json::from_str::<serde_json::Value>(&text)
                .ok()
                .and_then(|v| v.get("token")?.as_str().map(str::to_owned));
            Ok(key)
        }
        401 => Err("Invalid credentials (is your username already taken?)".into()),
        x => Err(format!("Server status {x}")),
    }
}

fn do_logout(cookie: String) -> Result<u16, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .build()
        .into();

    let mut response = agent
        .post(API_BASE_URL.to_owned() + "/logout")
        .header("cookie", cookie)
        .send_empty()
        .map_err(|e| format!("Request error: {e}"))?;

    Ok(response.status().as_u16())
}

fn do_logout_all(cookie: String) -> Result<u16, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .build()
        .into();

    let mut response = agent
        .post(API_BASE_URL.to_owned() + "/logout_all")
        .header("cookie", cookie)
        .send_empty()
        .map_err(|e| format!("Request error: {e}"))?;

    Ok(response.status().as_u16())
}

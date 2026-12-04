#![allow(dead_code)]

use serde::{Deserialize, Serialize};
use ureq::Agent;
use ureq::Error::StatusCode;

const API_BASE_URL: &str = "http://localhost:3000/api";

struct Profile {
    username: String,
    is_admin: bool,
}

/// The possible screens for the application to be on
#[derive(Default)]
enum AppState {
    /// The main screen with the code editor
    #[default]
    MainPage,
    /// Snippet explorer screen
    BrowseSnippets {
        filter: SnippetFilterMode,
        search_query: String,
        snippets: Vec<Snippet>,
    },
    /// Login screen
    Login {
        username: String,
        password: String,
        error: Option<String>,
    },
    /// New user registration screen
    Register {
        username: String,
        password: String,
        password_confirm: String,
        error: Option<String>,
    },
    /// (Admin panel) User management screen
    ManageUsers { users: Vec<UserMetadata> },
    /// (Admin panel) Active session manaagement screen
    ManageSessions { sessions: Vec<SessionMetadata> },
}

/// The top level data structure for the application
struct App {
    state: AppState,
    agent: Agent,
    profile: Option<Profile>,
    target: Target,
    snippet_uuid: Option<String>,
    snippet_title: String,
    snippet_is_public: bool,
    snippet_modified: bool,
    code: String,
    compiled: Result<String, OutputErr>,
}
impl Default for App {
    fn default() -> Self {
        Self {
            state: AppState::default(),
            agent: ureq::agent(),
            profile: None,
            snippet_uuid: None,
            snippet_title: "Untitled".to_owned(),
            snippet_is_public: false,
            snippet_modified: false,
            target: Target::default(),
            code: String::new(),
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
    // Entrypoint for GUI definition
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let mut next_state: Option<AppState> = None;

        match &mut self.state {
            AppState::MainPage => next_state = self.draw_explorer(ui),
            AppState::Login {
                username,
                password,
                error,
            } => {
                let mut submit = false;
                let mut cancel = false;

                // Login screen, comprises centered, vertically stacked:
                // - "Sign in" heading
                // - username text entry
                // - password text entry
                // - "Sign in" button
                // - "Cancel" button
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.heading("Sign in");

                        let user_resp =
                            ui.add(egui::TextEdit::singleline(username).hint_text("Username"));
                        let pass_resp = ui.add(
                            egui::TextEdit::singleline(password)
                                .password(true)
                                .hint_text("Password"),
                        );

                        let enter = (user_resp.lost_focus() || pass_resp.lost_focus())
                            && ui.input(|i| i.key_pressed(egui::Key::Enter));

                        if ui.button("Sign in").clicked() || enter {
                            submit = true;
                        }
                        if ui.button("Cancel").clicked() {
                            cancel = true;
                        }

                        if let Some(err) = error.as_ref() {
                            ui.colored_label(egui::Color32::RED, err);
                        }
                    });
                });

                if cancel {
                    // If cancel button pressed, return to the main screen without changing any other state
                    next_state = Some(AppState::MainPage);
                } else if submit {
                    // If log in button pressed, attempt to log in with the given
                    // credentials, showing a failed authendication message if
                    // a 401 error was received.
                    match do_login(&self.agent, username, password) {
                        Ok(_) => {
                            self.profile = Some(Profile {
                                username: username.clone(),
                                is_admin: user_is_admin(&self.agent, username).unwrap_or(false),
                            });
                            next_state = Some(AppState::MainPage);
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

                        if (ui.button("Register").clicked() || enter)
                            && (password == password_confirm)
                        {
                            submit = true;
                        }
                        if ui.button("Cancel").clicked() {
                            cancel = true;
                        }

                        if let Some(err) = error.as_ref() {
                            ui.colored_label(egui::Color32::RED, err);
                        }
                        if password != password_confirm {
                            ui.colored_label(egui::Color32::RED, "Passwords do not match");
                        }
                    });
                });

                if cancel {
                    // If cancel button pressed, return to the main screen without changing any other state
                    next_state = Some(AppState::MainPage);
                } else if submit {
                    // If register button pressed, attempt to register with the given
                    // credentials, showing a failure message if a 409 error was received.
                    match do_register(&self.agent, username, password)
                        .and_then(|_| do_login(&self.agent, username, password))
                    {
                        Ok(_) => {
                            self.profile = Some(Profile {
                                username: username.clone(),
                                is_admin: user_is_admin(&self.agent, username).unwrap_or(false),
                            });
                            next_state = Some(AppState::MainPage);
                        }
                        Err(e) => *error = Some(e),
                    }
                }
            }
            AppState::BrowseSnippets {
                filter,
                search_query,
                snippets,
            } => {
                let mut remove_i = None::<usize>;
                egui::CentralPanel::default().show(ui, |ui| {
                    if ui.button("Back").clicked() {
                        // Return to main page
                        next_state = Some(AppState::MainPage);
                    }
                    // If the user is signed in, allow switching between different
                    // snippet lists, including own snippets and public snippets.
                    // If the user is an admin, also allow viewing all snippets.
                    // On the other hand, if the user is signed out, do not
                    // present any options and simply show public snippets.
                    if let Some(profile) = &self.profile {
                        ui.horizontal(|ui| {
                            ui.selectable_value(filter, SnippetFilterMode::Mine, "My snippets");
                            ui.selectable_value(
                                filter,
                                SnippetFilterMode::Public,
                                "Public snippets",
                            );
                            if profile.is_admin {
                                ui.selectable_value(filter, SnippetFilterMode::All, "All snippets");
                            }
                        });
                    } else {
                        *filter = SnippetFilterMode::Public;
                    }

                    // Search bar
                    ui.add(egui::TextEdit::singleline(search_query).hint_text("Search"));

                    // Helper function for determining whether a specific
                    // snippet should be shown based on the active filter mode
                    let display_snippet = |snippet: &Snippet| {
                        if *filter == SnippetFilterMode::All {
                            true
                        } else if let Some(profile) = &self.profile
                            && *filter == SnippetFilterMode::Mine
                        {
                            snippet.owner == profile.username
                        } else {
                            snippet.is_public
                        }
                    };

                    // Fuzzy finding for snippet search
                    let mut matcher = code_fuzzy_match::FuzzyMatcher::new();

                    let mut items: Vec<_> = snippets
                        .iter()
                        .enumerate()
                        .filter(|&(_, sn)| display_snippet(sn))
                        .filter_map(|(i, sn)| {
                            if search_query.is_empty() {
                                Some((i, 0, sn))
                            } else if *search_query == sn.uuid {
                                // If a snippet's UUID matches the search bar
                                // exactly, show it. This allows searching
                                // snippets by UUID as well as title.
                                Some((i, usize::MAX, sn))
                            } else {
                                matcher
                                    .fuzzy_match(&sn.title, search_query)
                                    .map(|score| (score, i, sn))
                            }
                        })
                        .collect();
                    items.sort_by_key(|&(score, _, sn)| std::cmp::Reverse((score, sn.accessed_at)));

                    // Snippet list grid
                    egui::Grid::new("browse_snippets").show(ui, |ui| {
                        ui.label("Title");
                        ui.label("Author");
                        ui.label("Created");
                        ui.label("Modified");
                        // ui.label("ID");
                        ui.end_row();

                        for (i, _, snippet) in items {
                            ui.label(&snippet.title);
                            ui.label(&snippet.owner);
                            ui.label(format_datetime(snippet.created_at));
                            ui.label(format_datetime(snippet.accessed_at));
                            // ui.label(&snippet.uuid);

                            let open_button = ui.button("Open");
                            // Display a warning message when attempting to open
                            // a snippet while there are unsaved changes.
                            if ((!self.snippet_modified && open_button.clicked())
                                || (self.snippet_modified
                                    && egui::Popup::from_toggle_button_response(&open_button)
                                        .show(|ui| {
                                            ui.label("Warning: You have unsaved changes.");
                                            ui.button("Discard").clicked()
                                        })
                                        .is_some_and(|r| r.inner)))
                                && let Ok(response) = self
                                    .agent
                                    .get(format!("{API_BASE_URL}/snippet/{}", snippet.uuid))
                                    .call()
                                && let Ok(snippet) = response.into_body().read_json::<Snippet>()
                            {
                                // If opening a snippet, copy all its data
                                // into the code editor and switch back to the
                                // main page.
                                self.snippet_title = snippet.title.clone();
                                self.code = snippet.content.clone().unwrap_or_default();
                                if let Some(profile) = &self.profile
                                    && profile.username == snippet.owner
                                {
                                    self.snippet_uuid = Some(snippet.uuid.clone());
                                    self.snippet_is_public = snippet.is_public;
                                } else {
                                    self.snippet_uuid = None;
                                    self.snippet_is_public = false;
                                }
                                self.compiled = Err(OutputErr::NoCode);
                                next_state = Some(AppState::MainPage);
                            }

                            // If the user owns a snippet or is an admin, allow
                            // them to delete it, with a confirmation message.
                            if let Some(profile) = &self.profile
                                && (snippet.owner == profile.username || profile.is_admin)
                                && egui::Popup::from_toggle_button_response(&ui.button("Delete"))
                                    .show(|ui| ui.button("Confirm").clicked())
                                    .is_some_and(|r| r.inner)
                                && self
                                    .agent
                                    .delete(format!("{API_BASE_URL}/snippet/{}", snippet.uuid))
                                    .call()
                                    .is_ok()
                            {
                                remove_i = Some(i);
                            }

                            ui.end_row();
                        }
                    })
                });

                if ui.ctx().input(|i| i.pointer.any_click()) {
                    if let Some(profile) = &mut self.profile
                        && !user_is_admin(&self.agent, &profile.username).unwrap_or(false)
                    {
                        profile.is_admin = false;
                    }

                    if !authenticated(&self.agent) {
                        next_state = Some(AppState::MainPage);
                        self.profile = None;
                    }
                }

                if let Some(i) = remove_i {
                    snippets.remove(i);
                }
            }
            AppState::ManageUsers { users } => {
                // Admin panel for user management

                let mut remove_i = None::<usize>;
                egui::CentralPanel::default().show(ui, |ui| {
                    if ui.button("Back").clicked() {
                        next_state = Some(AppState::MainPage);
                    }
                    // User list grid
                    egui::Grid::new("manage_user_pane")
                        .num_columns(3)
                        .show(ui, |ui| {
                            // Header row
                            ui.label("Username");
                            ui.label("Account type");
                            ui.label("Account created");
                            ui.end_row();

                            for (i, user) in users.iter_mut().enumerate() {
                                let mut interacted = false;

                                ui.label(&user.username);
                                ui.label(if user.is_admin { "Admin" } else { "User" });
                                ui.label(format_datetime(user.created_at));

                                let manage_button = ui.button("Manage");
                                egui::Popup::from_toggle_button_response(&manage_button).show(
                                    |ui| {
                                        // Allow changing someone's admin status
                                        if ui
                                            .button(if user.is_admin {
                                                "Revoke admin"
                                            } else {
                                                "Make admin"
                                            })
                                            .clicked()
                                            && self
                                                .agent
                                                .put(format!(
                                                    "{API_BASE_URL}/user/{}/is_admin",
                                                    user.username
                                                ))
                                                .send_json(!user.is_admin)
                                                .is_ok()
                                        {
                                            user.is_admin ^= true;
                                            interacted = true;
                                        }
                                        // Forced logout button
                                        if ui.button("Log out all sessions").clicked() {
                                            let _ =
                                                do_logout_all(&self.agent, Some(&user.username));
                                            interacted = true;
                                        }
                                        // Forced account deletion button
                                        if ui.button("Delete account").clicked()
                                            && do_delete_account(&self.agent, &user.username)
                                                .is_ok()
                                        {
                                            remove_i = Some(i);
                                            interacted = true;
                                        }
                                    },
                                );
                                ui.end_row();

                                // If the admin made any changes, check to make
                                // sure they are still an admin. If their
                                // actions caused their own account deletion or
                                // revocation of admin privileges, send them
                                // back to the main page correspondingly.
                                if interacted {
                                    if let Some(profile) = &mut self.profile
                                        && !user_is_admin(&self.agent, &profile.username)
                                            .unwrap_or(false)
                                    {
                                        profile.is_admin = false;
                                        next_state = Some(AppState::MainPage);
                                    }

                                    if !authenticated(&self.agent) {
                                        next_state = Some(AppState::MainPage);
                                        self.profile = None;
                                    }
                                }
                            }
                        });
                });

                if ui.ctx().input(|i| i.pointer.any_click()) {
                    if let Some(profile) = &mut self.profile
                        && !user_is_admin(&self.agent, &profile.username).unwrap_or(false)
                    {
                        profile.is_admin = false;
                        next_state = Some(AppState::MainPage);
                    }

                    if !authenticated(&self.agent) {
                        next_state = Some(AppState::MainPage);
                        self.profile = None;
                    }
                }

                if let Some(i) = remove_i {
                    users.remove(i);
                }
            }
            AppState::ManageSessions { sessions } => {
                // Admin panel for session management

                let mut remove_i = None::<usize>;
                egui::CentralPanel::default().show(ui, |ui| {
                    if ui.button("Back").clicked() {
                        next_state = Some(AppState::MainPage);
                    }
                    egui::Grid::new("manage_session_pane")
                        .num_columns(4)
                        .show(ui, |ui| {
                            // Header row
                            ui.label("Username");
                            ui.label("Logged in");
                            ui.label("Last used");
                            ui.end_row();

                            for (i, session) in sessions.iter_mut().enumerate() {
                                ui.label(&session.user);
                                ui.label(format_datetime(session.created_at));
                                ui.label(format_datetime(session.accessed_at));

                                // Force logout button
                                if ui.button("Log out session").clicked()
                                    && do_logout(&self.agent, Some(&session.id)).is_ok()
                                {
                                    remove_i = Some(i);

                                    // If logging out a session, check to make
                                    // sure the active user is still logged in,
                                    // since it is possible they logged out
                                    // their own session. If they did, send
                                    // them back to the main page signed out
                                    if let Some(profile) = &mut self.profile
                                        && !user_is_admin(&self.agent, &profile.username)
                                            .unwrap_or(false)
                                    {
                                        profile.is_admin = false;
                                        next_state = Some(AppState::MainPage);
                                    }

                                    if !authenticated(&self.agent) {
                                        next_state = Some(AppState::MainPage);
                                        self.profile = None;
                                    }
                                }

                                ui.end_row();
                            }
                        });
                });

                if ui.ctx().input(|i| i.pointer.any_click()) {
                    if let Some(profile) = &mut self.profile
                        && !user_is_admin(&self.agent, &profile.username).unwrap_or(false)
                    {
                        profile.is_admin = false;
                    }

                    if !authenticated(&self.agent) {
                        next_state = Some(AppState::MainPage);
                        self.profile = None;
                    }
                }

                if let Some(i) = remove_i {
                    sessions.remove(i);
                }
            }
        }

        // if ui.ctx().input(|i| i.pointer.any_click()) && !authenticated(&self.agent) {
        //     self.profile = None;
        // }

        if ui.ctx().input(|i| i.pointer.any_click()) {
            if let Some(profile) = &mut self.profile
                && !user_is_admin(&self.agent, &profile.username).unwrap_or(false)
            {
                profile.is_admin = false;
            }

            if !authenticated(&self.agent) {
                self.profile = None;
            }
        }

        if let Some(s) = next_state {
            self.state = s;
        }
    }
}

impl App {
    fn draw_explorer(&mut self, ui: &mut egui::Ui) -> Option<AppState> {
        let mut next_state = None;
        egui::Panel::top("settings_and_profile").show(ui, |ui| {
            ui.horizontal(|ui| {
                // Selector for the output format
                ui.selectable_value(&mut self.target, Target::Interpreter, "Interpreted");
                ui.selectable_value(&mut self.target, Target::Uasm, "Uasm");
                ui.selectable_value(&mut self.target, Target::Uir, "UIR");
                ui.selectable_value(&mut self.target, Target::Tir, "TIR");
                if ui
                    .button(if self.target == Target::Interpreter {
                        "Run"
                    } else {
                        "Compile"
                    })
                    .clicked()
                {
                    // Request the backend to run the code formatter upon
                    // compile/run, and replace the code in the editor
                    if let Ok(fmt_response) = self
                        .agent
                        .post(format!("{API_BASE_URL}/format"))
                        .send(&self.code)
                        && let Ok(formatted) = fmt_response.into_body().read_to_string()
                    {
                        self.code = formatted;
                    }

                    // Request and store the output of the compiler or
                    // interpreter from the backend
                    let mut response = self
                        .agent
                        .post(format!("{API_BASE_URL}/compile"))
                        .config()
                        .http_status_as_error(false)
                        .build()
                        .send_json(CompileRequest::new(self.code.clone(), self.target.clone()))
                        .unwrap();
                    self.compiled = match response.status().as_u16() {
                        200..=299 => response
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
                    let mut clear_profile = false;
                    // Normal user account management buttons, including
                    // login/logout
                    match &self.profile {
                        Some(profile) => {
                            let name_button = ui.button(&profile.username);
                            egui::Popup::from_toggle_button_response(&name_button).show(|ui| {
                                if ui.button("Log out").clicked()
                                    && let Ok(_) | Err(StatusCode(401)) =
                                        do_logout(&self.agent, None)
                                {
                                    clear_profile = true;
                                }

                                if ui.button("Log out all sessions").clicked()
                                    && let Ok(_) | Err(StatusCode(401)) =
                                        do_logout_all(&self.agent, None)
                                {
                                    clear_profile = true;
                                }

                                if ui.button("Delete account").clicked()
                                    && let Ok(_) | Err(StatusCode(401)) =
                                        do_delete_account(&self.agent, &profile.username)
                                {
                                    clear_profile = true;
                                }
                            });

                            // Button to open admin panel, only displayed
                            // if the user is an admin
                            if profile.is_admin {
                                let admin_button = ui.button("Admin panel");
                                egui::Popup::from_toggle_button_response(&admin_button).show(
                                    |ui| {
                                        if ui.button("Users").clicked()
                                            && let Ok(resp) = self
                                                .agent
                                                .get(format!("{API_BASE_URL}/user"))
                                                .call()
                                            && let Ok(users) = resp.into_body().read_json()
                                        {
                                            next_state = Some(AppState::ManageUsers { users })
                                        }

                                        if ui.button("Sessions").clicked()
                                            && let Some(sessions) = list_sessions(&self.agent)
                                        {
                                            next_state =
                                                Some(AppState::ManageSessions { sessions });
                                        }
                                    },
                                );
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
                    // Button to open the snippets explorer
                    if ui.button("Browse snippets").clicked()
                        && let Ok(response) =
                            self.agent.get(format!("{API_BASE_URL}/snippet")).call()
                        && let Ok(snippets) = response.into_body().read_json()
                    {
                        next_state = Some(AppState::BrowseSnippets {
                            filter: SnippetFilterMode::default(),
                            search_query: String::new(),
                            snippets,
                        });
                    }
                    if clear_profile {
                        self.profile = None;
                    }
                });
            });

            // UI elements for saving snippets
            if self.profile.is_some() {
                ui.horizontal(|ui| {
                    // Button to save the current code as a new snippet,
                    // instead of overwriting a previous save
                    if ui
                        .add_enabled(!self.code.is_empty(), egui::Button::new("Save new"))
                        .clicked()
                    {
                        let snippet_data = SnippetSendData {
                            is_public: self.snippet_is_public,
                            title: &self.snippet_title,
                            content: &self.code,
                        };
                        if let Ok(response) = self
                            .agent
                            .post(format!("{API_BASE_URL}/snippet"))
                            .send_json(snippet_data)
                            && let Ok(value) = response.into_body().read_json::<serde_json::Value>()
                            && let Some(uuid) = value.get("uuid")
                            && let Some(uuid) = uuid.as_str()
                        {
                            self.snippet_uuid = Some(uuid.to_owned());
                            self.snippet_modified = false;
                        }
                    }
                    // Button to save to the snippet's existing UUID.
                    // Only active if the snippet has a UUID, the user has
                    // permission to write to it, and the snippet has been
                    // modified since last save.
                    if ui
                        .add_enabled(
                            !self.code.is_empty()
                                && self.snippet_uuid.is_some()
                                && self.snippet_modified,
                            egui::Button::new("Save"),
                        )
                        .clicked()
                        && let Some(uuid) = &self.snippet_uuid
                    {
                        let snippet_data = SnippetSendData {
                            is_public: self.snippet_is_public,
                            title: &self.snippet_title,
                            content: &self.code,
                        };
                        if self
                            .agent
                            .put(format!("{API_BASE_URL}/snippet/{}", uuid))
                            .send_json(snippet_data)
                            .is_ok()
                        {
                            self.snippet_modified = false;
                        }
                    }
                    self.snippet_modified |=
                        ui.text_edit_singleline(&mut self.snippet_title).changed();
                    self.snippet_modified |=
                        ui.checkbox(&mut self.snippet_is_public, "Public").changed();
                    if let Some(uuid) = &self.snippet_uuid {
                        ui.separator();
                        ui.label(uuid);
                    }
                });
            }
        });
        // Display the output of the compiler/interpreter, whether it is a
        // successful output or an error message, in the right pane.
        egui::Panel::right("compiled")
            .default_size(ui.available_width() / 2.0)
            .show(ui, |ui| match &mut self.compiled {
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
                                egui::TextEdit::multiline(&mut strip_ansi_escapes::strip_str(err))
                                    .code_editor()
                                    .interactive(false),
                            )
                        });
                }
                Err(err) => {
                    ui.add_sized(ui.available_size(), egui::Label::new(format!("{err}")));
                }
            });
        // Draw code editor on the left side
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    self.snippet_modified |= ui
                        .add_sized(
                            ui.available_size(),
                            egui::TextEdit::multiline(&mut self.code).code_editor(),
                        )
                        .changed()
                });
        });
        next_state
    }
}

/// Mode for filtering snippets in the snippet explorer
#[derive(Default, PartialEq, Eq)]
enum SnippetFilterMode {
    /// Show only snippets belonging to the signed in user
    #[default]
    Mine,
    /// Show only snippets that are shared publicly
    Public,
    /// Show all snippets (admin only)
    All,
}

#[derive(Deserialize)]
struct Snippet {
    uuid: String,
    owner: String,
    is_public: bool,
    created_at: i64,
    accessed_at: i64,
    title: String,
    content: Option<String>,
}

/// A compilation/run target
#[derive(Default, PartialEq, Serialize, Clone)]
#[serde(rename_all = "snake_case")]
enum Target {
    Interpreter,
    Uasm,
    Uir,
    #[default]
    Tir,
}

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

/// Attempt to log in with the given credentials
///
/// If successful, the session cookie is saved to the `Agent`
/// If an HTTP 401 was received, return the error message "Invalid credentials"
/// Otherwise, return a different error message
fn do_login(agent: &Agent, username: &str, password: &str) -> Result<(), String> {
    let body = serde_json::json!({
        "username": username,
        "password": password,
    });

    agent
        .post(format!("{API_BASE_URL}/login"))
        .send_json(body)
        .map(|_| ())
        .map_err(|e| {
            if matches!(e, StatusCode(401)) {
                "Invalid credentials".into()
            } else {
                e.to_string()
            }
        })
}

/// Attempt to register a new user with the given credentials
///
/// May fail if the given username already exists
fn do_register(agent: &Agent, username: &str, password: &str) -> Result<(), String> {
    let body = serde_json::json!({
        "username": username,
        "password": password,
    });

    agent
        .post(format!("{API_BASE_URL}/register"))
        .send_json(body)
        .map(|_| ())
        .map_err(|e| {
            if matches!(e, StatusCode(409)) {
                "Username taken".into()
            } else {
                e.to_string()
            }
        })
}

/// Log out the given session ID
///
/// May fail if the saved authentication cookie is invalid or expired
fn do_logout(agent: &Agent, session_id: Option<&str>) -> Result<u16, ureq::Error> {
    let uri = match session_id {
        Some(session_id) => format!("{API_BASE_URL}/logout/{session_id}"),
        None => format!("{API_BASE_URL}/logout_all"),
    };
    agent
        .post(uri)
        .send_empty()
        .map(|response| response.status().as_u16())
}

/// Log out all sessions of the given user
///
/// May fail if the saved authentication cookie is invalid or expired
fn do_logout_all(agent: &Agent, username: Option<&str>) -> Result<u16, ureq::Error> {
    let uri = match username {
        Some(username) => format!("{API_BASE_URL}/logout_all/{username}"),
        None => format!("{API_BASE_URL}/logout_all"),
    };
    agent
        .post(uri)
        .send_empty()
        .map(|response| response.status().as_u16())
}

/// Delete the given user
///
/// May fail if the saved authentication cookie is invalid or expired
fn do_delete_account(agent: &Agent, username: &str) -> Result<u16, ureq::Error> {
    agent
        .delete(format!("{API_BASE_URL}/user/{username}"))
        .call()
        .map(|response| response.status().as_u16())
}

#[derive(Deserialize)]
struct UserMetadata {
    username: String,
    is_admin: bool,
    created_at: i64,
}
/// Check if the given user is an admin
///
/// Used in the user management admin panel
fn user_is_admin(agent: &Agent, username: &str) -> Option<bool> {
    if let Ok(response) = agent.get(format!("{API_BASE_URL}/user/{username}")).call()
        && let Ok(user) = response.into_body().read_json::<UserMetadata>()
    {
        Some(user.is_admin)
    } else {
        None
    }
}

/// Check if the session cookie is authenticated
fn authenticated(agent: &Agent) -> bool {
    agent
        .head(format!("{API_BASE_URL}/authenticate"))
        .call()
        .is_ok()
}

/// Format a unix timestamp (seconds since 1970-01-01) as a human-readable
/// description in the local timezone
fn format_datetime(secs: i64) -> String {
    if let Some(utc) = chrono::DateTime::from_timestamp(secs, 0) {
        let local_time = utc.with_timezone(&chrono::Local);
        local_time.to_rfc2822()
        // local_time.to_rfc3339()
    } else {
        "[Unknown]".to_owned()
    }
}

/// Make a list of all active sessions for the admin panel
#[derive(Deserialize)]
struct SessionMetadata {
    id: String,
    user: String,
    created_at: i64,
    accessed_at: i64,
}
fn list_sessions(agent: &Agent) -> Option<Vec<SessionMetadata>> {
    if let Ok(response) = agent.get(format!("{API_BASE_URL}/session")).call()
        && let Ok(session) = response.into_body().read_json()
    {
        Some(session)
    } else {
        None
    }
}

#[derive(Serialize)]
struct SnippetSendData<'a> {
    is_public: bool,
    title: &'a str,
    content: &'a str,
}

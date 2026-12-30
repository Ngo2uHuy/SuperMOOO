use super::{NativeApp, combo, egui};
use crate::backend::account_routes_backend::{Command, Outcome, Snapshot};
use std::time::Instant;
use supermooo_infrastructure::network::{
    account_route::{IpPolicy, NetworkRoute},
    router::IpCheck,
};

const KINDS: [(&str, &str); 5] = [
    ("direct", "Trực tiếp"),
    ("proxy", "Proxy"),
    ("windows_vpn", "VPN Windows"),
    ("wireguard", "WireGuard"),
    ("manual_vpn", "VPN bật tay"),
];

#[derive(Default, PartialEq, Eq)]
pub(super) enum Tab {
    #[default]
    Accounts,
    Routes,
    Browsers,
}

enum Confirm {
    Delete(String, String),
    Check(String, String),
    ApproveFallback(String, String, String),
}

pub(super) struct State {
    snapshot: Option<Snapshot>,
    requested: bool,
    busy: bool,
    route: NetworkRoute,
    saved_route: NetworkRoute,
    account: String,
    policy: IpPolicy,
    saved_policy: IpPolicy,
    policy_loaded: bool,
    fallback_pending: bool,
    next_fallback: String,
    verified: Option<(String, IpCheck)>,
    check_operation: Option<String>,
    confirmation: Option<Confirm>,
}

fn new_route() -> NetworkRoute {
    NetworkRoute {
        id: String::new(),
        name: String::new(),
        kind: "proxy".into(),
        reference: None,
        expected_country: None,
        enabled: true,
    }
}

impl Default for State {
    fn default() -> Self {
        Self {
            snapshot: None,
            requested: false,
            busy: false,
            route: new_route(),
            saved_route: new_route(),
            account: String::new(),
            policy: IpPolicy::default(),
            saved_policy: IpPolicy::default(),
            policy_loaded: false,
            fallback_pending: false,
            next_fallback: String::new(),
            verified: None,
            check_operation: None,
            confirmation: None,
        }
    }
}

impl State {
    fn route_selected(&mut self, route: NetworkRoute) {
        self.saved_route = route.clone();
        self.route = route;
        self.verified = None;
    }

    fn policy_loaded(&mut self, policy: Option<IpPolicy>) {
        self.saved_policy = policy.unwrap_or_default();
        self.policy = self.saved_policy.clone();
        self.policy_loaded = true;
        self.next_fallback.clear();
    }
}

fn optional_field(ui: &mut egui::Ui, value: &mut Option<String>, hint: &str) {
    let mut text = value.clone().unwrap_or_default();
    if ui
        .add(egui::TextEdit::singleline(&mut text).hint_text(hint))
        .changed()
    {
        *value = (!text.is_empty()).then_some(text);
    }
}

impl NativeApp {
    fn submit_network(&mut self, command: Command) {
        self.route_form.busy = true;
        self.backend
            .submit_account_network(&self.runtime, self.events.clone(), command);
    }

    fn check_network(&mut self, id: String, allow_machine_wide: bool) {
        let account =
            (!self.route_form.account.is_empty()).then(|| self.route_form.account.clone());
        match self.backend.check_account_network(
            &self.runtime,
            self.events.clone(),
            id,
            account,
            allow_machine_wide,
        ) {
            Ok(operation) => {
                self.route_form.check_operation = Some(operation);
                self.route_form.verified = None;
                self.route_form.busy = true;
            }
            Err(error) => self.report_error(error.to_string()),
        }
    }

    pub(super) fn account_network_received(&mut self, result: Result<Outcome, String>) {
        let state = &mut self.route_form;
        state.busy = false;
        state.check_operation = None;
        match result {
            Ok(Outcome::List(snapshot)) => {
                let route = snapshot
                    .routes
                    .iter()
                    .find(|route| route.id == state.route.id)
                    .cloned();
                state.snapshot = Some(snapshot);
                if state.route == state.saved_route {
                    state.route_selected(route.unwrap_or_else(new_route));
                }
            }
            Ok(Outcome::Saved(route)) => {
                if let Some(snapshot) = &mut state.snapshot {
                    if let Some(item) = snapshot.routes.iter_mut().find(|item| item.id == route.id)
                    {
                        item.clone_from(&route);
                    } else {
                        snapshot.routes.push(route.clone());
                    }
                }
                state.route_selected(route);
                self.auto_reup_routes_changed();
                self.toast = Some(("Đã lưu tuyến mạng.".into(), Instant::now()));
            }
            Ok(Outcome::Deleted(id)) => {
                if let Some(snapshot) = &mut state.snapshot {
                    snapshot.routes.retain(|route| route.id != id);
                }
                state.route_selected(new_route());
                self.auto_reup_routes_changed();
                self.toast = Some(("Đã xoá tuyến mạng.".into(), Instant::now()));
            }
            Ok(Outcome::Policy(account, policy, pending, saved)) if account == state.account => {
                state.policy_loaded(policy);
                state.fallback_pending = pending;
                if saved {
                    self.publishing_loaded = false;
                    self.toast = Some(("Đã lưu chính sách IP.".into(), Instant::now()));
                }
            }
            Ok(Outcome::Policy(..)) => {}
            Ok(Outcome::Checked(id, check)) => state.verified = Some((id, check)),
            Err(error) => self.report_error(error),
        }
    }

    pub(super) fn account_routes_panel(&mut self, ui: &mut egui::Ui) {
        let state = &mut self.route_form;
        if !state.requested {
            state.requested = true;
            self.submit_network(Command::List);
        }
        let state = &mut self.route_form;
        let mut command = None;
        let mut check = None;
        let mut reference_error = None;
        let busy = state.busy || state.confirmation.is_some();
        ui.add_enabled_ui(!busy, |ui| {
            if ui.button("Tải lại danh sách tuyến").clicked() {
                command = Some(Command::List);
            }
            if ui.button("Tuyến mới").clicked() {
                state.route_selected(new_route());
            }
            let Some(snapshot) = state.snapshot.as_ref() else {
                return;
            };
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.strong("Tuyến mạng");
                let mut selected = state.route.id.clone();
                let mut choices = vec![(String::new(), "Tuyến mới")];
                choices.extend(
                    snapshot
                        .routes
                        .iter()
                        .map(|route| (route.id.clone(), route.name.as_str())),
                );
                if combo(
                    ui,
                    "network_route",
                    &mut selected,
                    &choices,
                    self.filters.entry("network_route").or_default(),
                ) {
                    let route = snapshot
                        .routes
                        .iter()
                        .find(|route| route.id == selected)
                        .cloned();
                    state.saved_route = route.unwrap_or_else(new_route);
                    state.route.clone_from(&state.saved_route);
                    state.verified = None;
                }
                ui.add(egui::TextEdit::singleline(&mut state.route.name).hint_text("Tên tuyến"));
                if combo(
                    ui,
                    "network_route_kind",
                    &mut state.route.kind,
                    &KINDS.map(|(key, label)| (key.to_owned(), label)),
                    self.filters.entry("network_route_kind").or_default(),
                ) {
                    state.route.reference = None;
                }
                if let Err(error) = route_reference(
                    ui,
                    &mut state.route,
                    snapshot,
                    self.filters.entry("network_route_ref").or_default(),
                ) {
                    reference_error = Some(error.to_string());
                }
                optional_field(
                    ui,
                    &mut state.route.expected_country,
                    "Quốc gia mong muốn (VN, US…)",
                );
                ui.checkbox(&mut state.route.enabled, "Bật tuyến");
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(
                            !state.route.name.trim().is_empty(),
                            egui::Button::new("Lưu tuyến"),
                        )
                        .clicked()
                    {
                        command = Some(Command::Save(state.route.clone()));
                    }
                    if ui
                        .add_enabled(
                            !state.route.id.is_empty()
                                && state.route.enabled
                                && state.route == state.saved_route,
                            egui::Button::new("Kiểm tra IP & quốc gia"),
                        )
                        .clicked()
                    {
                        if state.route.is_machine_wide() {
                            state.confirmation = Some(Confirm::Check(
                                state.route.id.clone(),
                                state.route.name.clone(),
                            ));
                        } else {
                            check = Some((state.route.id.clone(), false));
                        }
                    }
                    if ui
                        .add_enabled(!state.route.id.is_empty(), egui::Button::new("Xoá tuyến"))
                        .clicked()
                    {
                        state.confirmation = Some(Confirm::Delete(
                            state.route.id.clone(),
                            state.saved_route.name.clone(),
                        ));
                    }
                });
                if let Some((id, verified)) = &state.verified
                    && id == &state.route.id
                {
                    ui.label(format!(
                        "IP {} · Quốc gia {}",
                        verified.ip,
                        verified.country.as_deref().unwrap_or("không tra được")
                    ));
                }
            });
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.strong("Chính sách IP của tài khoản");
                let accounts = self
                    .connections
                    .iter()
                    .map(|row| (row.id.clone(), row.display_name.as_str()))
                    .collect::<Vec<_>>();
                if combo(
                    ui,
                    "network_policy_account",
                    &mut state.account,
                    &accounts,
                    self.filters.entry("network_policy_account").or_default(),
                ) {
                    state.policy_loaded = false;
                    state.verified = None;
                    command = Some(Command::LoadPolicy(state.account.clone()));
                } else if !state.account.is_empty()
                    && ui
                        .add_enabled(
                            state.policy == state.saved_policy,
                            egui::Button::new("Tải lại chính sách IP"),
                        )
                        .clicked()
                {
                    command = Some(Command::LoadPolicy(state.account.clone()));
                }
                if !state.policy_loaded {
                    return;
                }
                if policy_fields(ui, state, &mut self.filters) {
                    command = Some(Command::SavePolicy(
                        state.account.clone(),
                        (!state.policy.route_id.is_empty()).then(|| state.policy.clone()),
                    ));
                }
            });
        });
        if let Some(id) = &state.check_operation {
            ui.horizontal(|ui| {
                ui.spinner();
                if ui.button("Huỷ kiểm tra").clicked() {
                    self.backend.cancel(id);
                }
            });
        } else if state.busy {
            ui.spinner();
        }
        if let Some(confirmation) = &state.confirmation {
            let mut close = false;
            egui::Modal::new(egui::Id::new("confirm_account_route")).show(ui.ctx(), |ui| {
                match confirmation {
                    Confirm::Delete(id, name) => {
                        ui.label(format!("Xoá tuyến «{name}»?"));
                        if ui.button("Xoá tuyến").clicked() {
                            command = Some(Command::Delete(id.clone()));
                            close = true;
                        }
                    }
                    Confirm::Check(id, name) => {
                        ui.label(format!("Kiểm tra «{name}» có thể bật VPN cả máy và làm gián đoạn kết nối hiện tại."));
                        if ui.button("Kiểm tra").clicked() {
                            check = Some((id.clone(), true));
                            close = true;
                        }
                    }
                    Confirm::ApproveFallback(account, route, name) => {
                        ui.label(format!("Duyệt dùng tuyến dự phòng «{name}» khi tuyến chính không khả dụng?"));
                        if ui.button("Duyệt tuyến").clicked() {
                            command = Some(Command::ApproveFallback(account.clone(), route.clone()));
                            close = true;
                        }
                    }
                }
                if ui.button("Huỷ").clicked() { close = true; }
            });
            if close {
                state.confirmation = None;
            }
        }
        if let Some(command) = command {
            self.submit_network(command);
        } else if let Some((id, allowed)) = check {
            self.check_network(id, allowed);
        } else if let Some(error) = reference_error {
            self.report_error(error);
        }
    }
}

fn route_reference(
    ui: &mut egui::Ui,
    route: &mut NetworkRoute,
    snapshot: &Snapshot,
    filter: &mut String,
) -> supermooo_core::AppResult<()> {
    let mut reference = route.reference.clone().unwrap_or_default();
    match route.kind.as_str() {
        "proxy" => {
            let choices = snapshot
                .profiles
                .iter()
                .map(|profile| (profile.id.clone(), profile.name.as_str()))
                .collect::<Vec<_>>();
            ui.label("Hồ sơ proxy");
            combo(ui, "route_proxy", &mut reference, &choices, filter);
            if choices.is_empty() {
                ui.small(
                    "Tạo hồ sơ proxy trong Cài đặt & hệ thống, sau đó tải lại danh sách tuyến.",
                );
            }
        }
        "windows_vpn" => {
            ui.label("VPN Windows");
            if let Ok(vpns) = &snapshot.vpns {
                let choices = vpns
                    .iter()
                    .map(|name| (name.clone(), name.as_str()))
                    .collect::<Vec<_>>();
                combo(ui, "route_vpn", &mut reference, &choices, filter);
            }
            ui.text_edit_singleline(&mut reference);
        }
        "wireguard" | "manual_vpn" => {
            let hint = if route.kind == "wireguard" {
                "Đường dẫn file WireGuard .conf"
            } else {
                "Tên ứng dụng VPN"
            };
            ui.add(egui::TextEdit::singleline(&mut reference).hint_text(hint));
            if route.kind == "wireguard"
                && ui.button("Chọn file .conf").clicked()
                && let Some(path) = supermooo_core::platform::pick_wireguard_config()?
            {
                reference = path.to_string_lossy().into_owned();
            }
        }
        _ => return Ok(()),
    }
    route.reference = (!reference.is_empty()).then_some(reference);
    Ok(())
}

fn policy_fields(
    ui: &mut egui::Ui,
    state: &mut State,
    filters: &mut std::collections::HashMap<&'static str, String>,
) -> bool {
    let Some(snapshot) = &state.snapshot else {
        return false;
    };
    let policy = &mut state.policy;
    let route_labels = snapshot
        .routes
        .iter()
        .map(|route| {
            if route.enabled {
                route.name.clone()
            } else {
                format!("{} · Đang tắt", route.name)
            }
        })
        .collect::<Vec<_>>();
    let mut choices = vec![(String::new(), "Dùng tuyến mặc định của tài khoản")];
    choices.extend(
        snapshot
            .routes
            .iter()
            .zip(&route_labels)
            .map(|(route, label)| (route.id.clone(), label.as_str())),
    );
    ui.label("Tuyến chính");
    combo(
        ui,
        "policy_primary",
        &mut policy.route_id,
        &choices,
        filters.entry("policy_primary").or_default(),
    );
    if !policy.route_id.is_empty() {
        optional_field(
            ui,
            &mut policy.country_code,
            "Quốc gia cho tài khoản (không bắt buộc)",
        );
        combo(
            ui,
            "policy_ip_mode",
            &mut policy.ip_mode,
            &[
                ("stable_country".into(), "Ổn định theo quốc gia"),
                ("pinned".into(), "IP cố định"),
            ],
            filters.entry("policy_ip_mode").or_default(),
        );
        if policy.ip_mode == "pinned" {
            optional_field(ui, &mut policy.pinned_ip, "Địa chỉ IP cố định");
        }
        if let Some((id, value)) = &state.verified
            && id == &policy.route_id
            && ui.button("Ghim IP vừa kiểm tra").clicked()
        {
            policy.ip_mode = "pinned".into();
            policy.pinned_ip = Some(value.ip.clone());
        }
        combo(
            ui,
            "policy_failover",
            &mut policy.failover,
            &[
                ("strict".into(), "Chỉ dùng tuyến chính"),
                ("ask".into(), "Chờ duyệt tuyến dự phòng"),
                ("auto_same_country".into(), "Tự dùng dự phòng cùng quốc gia"),
            ],
            filters.entry("policy_failover").or_default(),
        );
        let mut remove = None;
        let fallbacks = policy.fallback_route_ids.as_deref().unwrap_or_default();
        for (index, id) in fallbacks.iter().enumerate() {
            ui.horizontal(|ui| {
                let route = snapshot.routes.iter().find(|route| &route.id == id);
                let name = route.map_or(id.as_str(), |route| &route.name);
                ui.label(name);
                if ui.small_button("Bỏ tuyến dự phòng").clicked() {
                    remove = Some(index);
                }
                if policy.failover == "ask" {
                    if policy.approved_fallback_route_id.as_ref() == Some(id) {
                        ui.label("Đã duyệt");
                    } else if state.fallback_pending
                        && route.is_some_and(|route| route.enabled)
                        && *policy == state.saved_policy
                        && ui.small_button("Duyệt tuyến dự phòng").clicked()
                    {
                        state.confirmation = Some(Confirm::ApproveFallback(
                            state.account.clone(),
                            id.clone(),
                            name.to_owned(),
                        ));
                    }
                }
            });
        }
        let mut choices = vec![(String::new(), "Chọn tuyến dự phòng")];
        choices.extend(
            snapshot
                .routes
                .iter()
                .zip(&route_labels)
                .filter(|(route, _)| route.id != policy.route_id && !fallbacks.contains(&route.id))
                .map(|(route, label)| (route.id.clone(), label.as_str())),
        );
        if combo(
            ui,
            "policy_fallback",
            &mut state.next_fallback,
            &choices,
            filters.entry("policy_fallback").or_default(),
        ) && !state.next_fallback.is_empty()
        {
            policy
                .fallback_route_ids
                .get_or_insert_with(Vec::new)
                .push(std::mem::take(&mut state.next_fallback));
        }
        if let Some(index) = remove
            && let Some(list) = &mut policy.fallback_route_ids
        {
            list.remove(index);
            if list.is_empty() {
                policy.fallback_route_ids = None;
            }
        }
    }
    ui.add_enabled(
        *policy != state.saved_policy,
        egui::Button::new("Lưu chính sách IP"),
    )
    .clicked()
}

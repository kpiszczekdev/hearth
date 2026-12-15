//! Screens. Drawing functions only read state and return actions; actions are
//! applied afterwards so the borrow checker stays out of the way.

use std::time::{Duration, Instant};

use chrono::{Datelike, Local, TimeZone};
use eframe::egui::{
    self, Align, Align2, CornerRadius, Frame, Id, Key, KeyboardShortcut, Layout, Margin, Modifiers,
    Rect, RichText, Sense, StrokeKind, TextEdit, UiBuilder, pos2, vec2,
};
use hearth_proto::{
    ChannelId, ChannelKind, ClientMsg, MAX_MESSAGE_CHARS, MAX_SPACE_NAME, SpaceId, UserId,
    normalize_invite, normalize_space_name,
};

use crate::app::{AddTab, HearthApp, Modal, Phase, Place, Session, View};
use crate::config::{PeerAudio, default_server};
use crate::theme::*;

enum Action {
    Open(View),
    Place(Place),
    Join(ChannelId),
    Leave,
    Flags {
        muted: bool,
        deafened: bool,
    },
    Settings,
    Create(SpaceId, ChannelKind),
    Delete(ChannelId),
    LoadOlder,
    Send,
    ToggleMembers,
    AddSpace(AddTab),
    Invite(SpaceId),
    LeaveSpace(SpaceId),
    DeleteSpace(SpaceId),
    Kick(SpaceId, UserId),
    /// Someone's volume or mute, only as this user hears them.
    PeerAudio(UserId, PeerAudio),
    SaveConfig,
}

fn apply(app: &mut HearthApp, actions: Vec<Action>) {
    for a in actions {
        match a {
            Action::Open(v) => app.open_view(v),
            Action::Place(p) => app.open_place(p),
            Action::Join(c) => app.join_voice(c),
            Action::Leave => app.leave_voice(),
            Action::Flags { muted, deafened } => app.set_voice_flags(muted, deafened),
            Action::Settings => {
                app.devices = None;
                app.modal = Modal::Settings;
            }
            Action::Create(space, kind) => {
                app.modal = Modal::CreateChannel {
                    space,
                    name: String::new(),
                    kind,
                }
            }
            Action::Delete(id) => app.modal = Modal::DeleteChannel(id),
            Action::AddSpace(tab) => {
                app.modal = Modal::AddSpace {
                    tab,
                    name: String::new(),
                    code: String::new(),
                }
            }
            Action::Invite(id) => app.modal = Modal::Invite(id),
            Action::LeaveSpace(id) => app.modal = Modal::LeaveSpace(id),
            Action::DeleteSpace(id) => app.modal = Modal::DeleteSpace(id),
            Action::Kick(space, user) => app.modal = Modal::Kick { space, user },
            Action::LoadOlder => app.load_older(),
            Action::Send => app.send_draft(),
            Action::PeerAudio(user, audio) => app.set_peer_audio(user, audio),
            Action::SaveConfig => app.cfg.save(),
            Action::ToggleMembers => {
                app.cfg.show_members = !app.cfg.show_members;
                app.cfg.save();
            }
        }
    }
}

// ───────────────────────────── Login ─────────────────────────────

pub fn login(app: &mut HearthApp, ctx: &egui::Context) {
    egui::CentralPanel::default()
        .frame(Frame::new().fill(BG0))
        .show(ctx, |ui| {
            let full = ui.max_rect();
            // Brand and form sit together as one group, centred on the window, so the
            // composition holds at 880 px and on a maximized 1920 px screen alike.
            const BRAND_W: f32 = 360.0;
            const CARD_W: f32 = 380.0;
            const BRAND_H: f32 = 214.0;
            let gap = ((full.width() - 780.0) * 0.25).clamp(48.0, 120.0);
            let group_w = BRAND_W + gap + CARD_W;
            // Too narrow for both: the form alone, centred.
            let solo = full.width() < group_w + 80.0;
            let left = (full.center().x - group_w / 2.0).max(full.left() + 40.0);
            let mid_y = full.center().y;

            let brand = Rect::from_min_size(
                pos2(left, (mid_y - BRAND_H / 2.0).max(full.top() + 40.0)),
                vec2(BRAND_W, BRAND_H),
            );
            let mut b = ui.new_child(
                UiBuilder::new()
                    .max_rect(brand)
                    .layout(Layout::top_down(Align::Min)),
            );
            if !solo {
                let (dot, _) = b.allocate_exact_size(vec2(44.0, 44.0), Sense::hover());
                b.painter().circle_filled(dot.center(), 20.0, ACCENT);
                b.painter().circle_filled(dot.center(), 11.0, BG0);
                b.painter().circle_filled(dot.center(), 6.0, ACCENT_HI);
                b.add_space(20.0);
                b.label(RichText::new("Hearth").font(bold(44.0)).color(TEXT));
                b.add_space(6.0);
                b.label(
                    RichText::new("Voice and text for your people.\nNo feeds. No noise.")
                        .font(regular(16.0))
                        .color(MUTED),
                );
                b.add_space(28.0);
                b.label(
                    RichText::new("Open source  ·  Encrypted voice  ·  No ads")
                        .font(regular(12.5))
                        .color(FAINT),
                );
            }

            // Form column.
            let card_w = CARD_W;
            let card_rect = Rect::from_center_size(
                pos2(
                    if solo {
                        full.center().x
                    } else {
                        left + BRAND_W + gap + card_w / 2.0
                    },
                    mid_y,
                ),
                vec2(card_w, 460.0),
            );
            let mut c = ui.new_child(
                UiBuilder::new()
                    .max_rect(card_rect)
                    .layout(Layout::top_down(Align::Min)),
            );
            card(BG1).show(&mut c, |ui| {
                ui.set_width(card_w - 48.0);
                login_form(app, ui);
            });
        });
}

fn field_label(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).font(semibold(12.5)).color(MUTED));
}

fn text_field(ui: &mut egui::Ui, value: &mut String, hint: &str, password: bool) -> egui::Response {
    ui.add(
        TextEdit::singleline(value)
            .hint_text(RichText::new(hint).color(FAINT))
            .password(password)
            .font(regular(14.5))
            .margin(Margin::symmetric(12, 10))
            .desired_width(f32::INFINITY),
    )
}

fn login_form(app: &mut HearthApp, ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();
    let connecting = app.phase == Phase::Connecting;
    let register = app.login.register;
    ui.spacing_mut().item_spacing.y = 6.0;

    ui.label(
        RichText::new(if register {
            "Create your account"
        } else {
            "Welcome back"
        })
        .font(bold(24.0))
        .color(TEXT),
    );
    let default = default_server();
    let show_server = default.is_none() || app.login.custom_server;
    ui.label(
        RichText::new(match (register, show_server) {
            (true, _) => "Pick a name your friends will recognise.",
            (false, true) => "Sign in to a Hearth server.",
            (false, false) => "Sign in to Hearth.",
        })
        .font(regular(14.5))
        .color(MUTED),
    );
    ui.add_space(14.0);

    let mut r1 = None;
    if show_server {
        field_label(ui, "Server address");
        r1 = Some(text_field(
            ui,
            &mut app.login.server,
            "example.com or 192.168.1.20",
            false,
        ));
        if let Some(d) = default
            && !connecting
            && text_link(ui, &format!("Use {d} instead"), 12.5).clicked()
        {
            app.login.server = d.to_string();
            app.login.custom_server = false;
        }
        ui.add_space(6.0);
    }
    field_label(ui, "Username");
    let r2 = text_field(ui, &mut app.login.username, "your name", false);
    ui.add_space(6.0);
    field_label(ui, "Password");
    let r3 = text_field(
        ui,
        &mut app.login.password,
        if register {
            "at least 8 characters"
        } else {
            ""
        },
        true,
    );
    let mut r4 = None;
    if register {
        ui.add_space(6.0);
        field_label(ui, "Sign-up code");
        r4 = Some(text_field(
            ui,
            &mut app.login.signup_code,
            "from the server's owner, if it asks for one",
            false,
        ));
    }
    ui.add_space(14.0);

    let enter = ui.input(|i| i.key_pressed(Key::Enter))
        && (r1.is_some_and(|r| r.lost_focus())
            || r2.lost_focus()
            || r3.lost_focus()
            || r4.is_some_and(|r| r.lost_focus()));
    let label = match (connecting, register) {
        (true, _) => "Connecting…",
        (false, true) => "Create account",
        (false, false) => "Sign in",
    };
    let clicked = primary_button(ui, label, ui.available_width(), !connecting).clicked();
    if (clicked || enter) && !connecting {
        app.submit_login(&ctx);
    }

    if let Some(err) = &app.login.error {
        ui.add_space(6.0);
        ui.label(
            RichText::new(format!("⚠  {err}"))
                .font(regular(12.5))
                .color(BRICK),
        );
    }

    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.label(
            RichText::new(if register {
                "Have an account?"
            } else {
                "New here?"
            })
            .color(MUTED),
        );
        let link = ui.add(
            egui::Label::new(
                RichText::new(if register {
                    "Sign in"
                } else {
                    "Create an account"
                })
                .font(semibold(14.5))
                .color(ACCENT_HI),
            )
            .sense(Sense::click()),
        );
        if link
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
            && !connecting
        {
            app.login.register = !register;
            app.login.error = None;
        }
    });
    if !show_server && !connecting {
        ui.add_space(2.0);
        if text_link(ui, "Run your own server? Connect to it", 12.5).clicked() {
            app.login.custom_server = true;
            app.login.server.clear();
        }
    }
}

/// Inline link text that answers the pointer.
fn text_link(ui: &mut egui::Ui, label: &str, size: f32) -> egui::Response {
    let font = if size < 14.0 {
        semibold(12.5)
    } else {
        semibold(14.5)
    };
    let resp = ui
        .add(
            egui::Label::new(RichText::new(label).font(font).color(ACCENT_HI))
                .sense(Sense::click()),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if resp.hovered() {
        let r = resp.rect;
        ui.painter()
            .hline(r.x_range(), r.bottom() - 1.0, stroke(1.0, ACCENT_HI));
    }
    resp
}

// ───────────────────────────── Main window ─────────────────────────────

/// Ember tint behind the picked row.
const PICKED: egui::Color32 = egui::Color32::from_rgb(0x33, 0x22, 0x19);
/// Your own message bubbles: a deep ember, so they read as yours at a glance.
const MINE: egui::Color32 = egui::Color32::from_rgb(0x4E, 0x2B, 0x19);
/// The hairline between panes.
const EDGE: egui::Color32 = egui::Color32::from_rgb(0x2A, 0x24, 0x20);
/// The width of the left pane, which the brand in the top bar lines up with.
const NAV_W: f32 = 264.0;

/// Panes sit flush against each other and the window edge, split by one hairline,
/// so every edge is straight and every gap is the same: none.
fn pane(fill: egui::Color32) -> Frame {
    Frame::new().fill(fill)
}

/// The hairline on one side of a pane.
fn edge_line(ui: &egui::Ui, side: Align2) {
    let r = ui.clip_rect();
    let p = ui.painter();
    match side {
        Align2::RIGHT_CENTER => p.vline(r.right() - 0.5, r.y_range(), stroke(1.0, EDGE)),
        Align2::LEFT_CENTER => p.vline(r.left() + 0.5, r.y_range(), stroke(1.0, EDGE)),
        _ => p.hline(r.x_range(), r.bottom() - 0.5, stroke(1.0, EDGE)),
    };
}

pub fn main(app: &mut HearthApp, ctx: &egui::Context) {
    let Some(s) = &app.sess else { return };
    let in_space = matches!(s.place, Place::Space(_));
    // The people pane gives way first when the window gets narrow.
    let room = ctx.screen_rect().width() >= 1040.0;
    let mut actions = Vec::new();
    top_bar(app, ctx, &mut actions);
    sidebar(app, ctx, &mut actions);
    if app.cfg.show_members && in_space && room {
        people(app, ctx, &mut actions);
    }
    center(app, ctx, &mut actions);
    apply(app, actions);
}

/// The Hearth mark: an ember ring round a glowing core.
pub fn mark(p: &egui::Painter, c: egui::Pos2, r: f32, ground: egui::Color32) {
    p.circle_filled(c, r, ACCENT);
    p.circle_filled(c, r * 0.56, ground);
    p.circle_filled(c, r * 0.3, ACCENT_HI);
}

fn fit(ui: &egui::Ui, text: &str, font: egui::FontId, max: f32) -> String {
    let width = |t: &str| {
        ui.painter()
            .layout_no_wrap(t.to_string(), font.clone(), TEXT)
            .size()
            .x
    };
    if width(text) <= max {
        return text.to_string();
    }
    let mut chars: Vec<char> = text.chars().collect();
    while !chars.is_empty() {
        chars.pop();
        let t: String = chars.iter().collect::<String>() + "…";
        if width(&t) <= max {
            return t;
        }
    }
    "…".into()
}

// ---- Top bar: the mark, a tab per space, and your own voice controls ----

fn top_bar(app: &HearthApp, ctx: &egui::Context, actions: &mut Vec<Action>) {
    let s = app.sess.as_ref().expect("session");
    egui::TopBottomPanel::top("top")
        .exact_height(52.0)
        .show_separator_line(false)
        .frame(Frame::new().fill(RAIL).inner_margin(Margin {
            left: 20,
            right: 12,
            top: 0,
            bottom: 0,
        }))
        .show(ctx, |ui| {
            edge_line(ui, Align2::CENTER_BOTTOM);
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let start = ui.cursor().left();
                let (r, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
                mark(ui.painter(), r.center(), 10.0, RAIL);
                ui.add_space(6.0);
                ui.label(RichText::new("Hearth").font(bold(16.0)).color(TEXT));
                // The tabs start where the conversation starts, past the left pane.
                let to_tabs = NAV_W + 12.0 - (ui.cursor().left() - start) - 20.0;
                ui.add_space(to_tabs.max(16.0));

                let right = 156.0;
                let tabs_w = (ui.available_width() - right).max(120.0);
                egui::ScrollArea::horizontal()
                    .id_salt("tabs")
                    .max_width(tabs_w)
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                    .show(ui, |ui| {
                        ui.horizontal_centered(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            let home = s.place == Place::Home;
                            if tab(ui, "Messages", home, s.home_unread())
                                .on_hover_text("Private conversations")
                                .clicked()
                            {
                                actions.push(Action::Place(Place::Home));
                            }
                            for space in &s.spaces {
                                let picked = s.place == Place::Space(space.id);
                                let resp = tab(ui, &space.name, picked, s.space_unread(space.id));
                                if resp.clicked() {
                                    actions.push(Action::Place(Place::Space(space.id)));
                                }
                                resp.context_menu(|ui| space_menu(ui, s, space, actions));
                            }
                            if add_tab(ui).clicked() {
                                actions.push(Action::AddSpace(AddTab::Create));
                            }
                        });
                    });

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    let (r, resp) = ui.allocate_exact_size(vec2(36.0, 36.0), Sense::hover());
                    avatar(
                        ui.painter(),
                        r.center(),
                        14.0,
                        s.me.id,
                        &s.me.name,
                        app.is_speaking(s.me.id) && !s.muted,
                    );
                    resp.on_hover_text(&s.me.name);
                    ui.add_space(4.0);
                    if icon_button(ui, "Settings", false, icon_gear).clicked() {
                        actions.push(Action::Settings);
                    }
                    let (muted, deafened) = (s.muted, s.deafened);
                    if icon_button(
                        ui,
                        if deafened { "Undeafen" } else { "Deafen" },
                        deafened,
                        |p, c, col| {
                            icon_headphones(p, c, if deafened { BRICK } else { col }, deafened)
                        },
                    )
                    .clicked()
                    {
                        actions.push(Action::Flags {
                            muted: if deafened { false } else { muted },
                            deafened: !deafened,
                        });
                    }
                    if icon_button(
                        ui,
                        if muted { "Unmute" } else { "Mute" },
                        muted,
                        |p, c, col| icon_mic(p, c, if muted { BRICK } else { col }, muted),
                    )
                    .clicked()
                    {
                        actions.push(Action::Flags {
                            muted: !muted,
                            deafened: if muted { false } else { deafened },
                        });
                    }
                });
            });
        });
}

fn tab(ui: &mut egui::Ui, label: &str, picked: bool, unread: bool) -> egui::Response {
    let text = fit(ui, label, semibold(14.5), 180.0);
    let tw = ui
        .painter()
        .layout_no_wrap(text.clone(), semibold(14.5), TEXT)
        .size()
        .x;
    let w = tw + 28.0 + if unread { 12.0 } else { 0.0 };
    let (r, resp) = ui.allocate_exact_size(vec2(w, 34.0), Sense::click());
    let hot = resp.hovered();
    let p = ui.painter();
    let round = CornerRadius::same(17);
    if picked {
        p.rect_filled(r, round, BG2);
    } else if hot {
        p.rect_filled(r, round, BG0);
    }
    p.text(
        pos2(r.left() + 14.0, r.center().y),
        Align2::LEFT_CENTER,
        text,
        semibold(14.5),
        if picked || hot { TEXT } else { MUTED },
    );
    if unread {
        p.circle_filled(pos2(r.right() - 13.0, r.center().y), 3.5, ACCENT);
    }
    if resp.has_focus() {
        p.rect_stroke(r, round, stroke(1.5, ACCENT), StrokeKind::Inside);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn add_tab(ui: &mut egui::Ui) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(vec2(34.0, 34.0), Sense::click());
    let p = ui.painter();
    let hot = resp.hovered();
    if hot {
        p.circle_filled(r.center(), 17.0, BG0);
    }
    let c = r.center();
    let col = if hot { ACCENT_HI } else { FAINT };
    p.line_segment(
        [pos2(c.x - 6.0, c.y), pos2(c.x + 6.0, c.y)],
        stroke(1.8, col),
    );
    p.line_segment(
        [pos2(c.x, c.y - 6.0), pos2(c.x, c.y + 6.0)],
        stroke(1.8, col),
    );
    if resp.has_focus() {
        p.circle_stroke(c, 16.0, stroke(1.5, ACCENT));
    }
    resp.on_hover_text("Create or join a space")
        .on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The voice room you are in, at the foot of the left pane: where you are, whether
/// it works, and the way out.
fn voice_dock(app: &HearthApp, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    let s = app.sess.as_ref().expect("session");
    let Some(mine) = s.my_voice() else { return };
    let room = s
        .channel(mine.channel_id)
        .map(|c| c.name.clone())
        .unwrap_or_default();
    let space = space_name(app, mine.space_id);
    let connected = app.voice.is_some();
    let problem = app.voice_problem.as_deref();
    let (state, color) = match (problem, connected) {
        (Some(_), _) => ("Voice problem", BRICK),
        (None, true) => ("Voice connected", GREEN),
        (None, false) => ("Connecting…", MUTED),
    };
    let r = ui.max_rect();
    ui.painter()
        .hline(r.x_range(), r.top() + 0.5, stroke(1.0, EDGE));
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        ui.add_space(20.0);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 7.0;
                let (d, _) = ui.allocate_exact_size(vec2(8.0, 16.0), Sense::hover());
                ui.painter().circle_filled(d.center(), 4.0, color);
                ui.label(RichText::new(state).font(semibold(13.5)).color(color));
            });
            let w = ui.available_width() - 56.0;
            ui.label(
                RichText::new(fit(ui, &format!("{room} · {space}"), regular(12.5), w))
                    .font(regular(12.5))
                    .color(MUTED),
            );
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_space(12.0);
            if leave_button(ui).clicked() {
                actions.push(Action::Leave);
            }
        });
    });
    if let Some(p) = problem {
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.add_space(20.0);
            ui.add(egui::Label::new(RichText::new(p).font(regular(12.5)).color(BRICK)).wrap());
        });
    }
    ui.add_space(12.0);
}

/// Hang up: a phone handset, red on hover.
fn leave_button(ui: &mut egui::Ui) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(vec2(36.0, 36.0), Sense::click());
    let hot = resp.hovered();
    let p = ui.painter();
    p.rect_filled(r, CornerRadius::same(10), if hot { BRICK } else { BG2 });
    if resp.has_focus() {
        p.rect_stroke(
            r,
            CornerRadius::same(10),
            stroke(1.5, ACCENT),
            StrokeKind::Inside,
        );
    }
    let c = r.center();
    let col = if hot { TEXT } else { BRICK };
    // The handset lying down: a shallow arc with a pad at each end.
    let pts: Vec<egui::Pos2> = (0..=12)
        .map(|i| {
            let t = std::f32::consts::PI * (1.15 + 0.7 * i as f32 / 12.0);
            pos2(c.x + 8.0 * t.cos(), c.y + 5.0 + 8.0 * t.sin())
        })
        .collect();
    p.add(egui::Shape::line(pts, stroke(3.0, col)));
    for sx in [-1.0, 1.0] {
        let pad = Rect::from_center_size(pos2(c.x + sx * 7.0, c.y + 2.5), vec2(5.0, 4.0));
        p.rect_filled(pad, CornerRadius::same(1), col);
    }
    resp.on_hover_text("Leave voice")
        .on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn space_menu(
    ui: &mut egui::Ui,
    s: &Session,
    space: &hearth_proto::Space,
    actions: &mut Vec<Action>,
) {
    if ui.button("Invite people").clicked() {
        actions.push(Action::Invite(space.id));
        ui.close_menu();
    }
    ui.separator();
    if s.owns(space.id) {
        if ui
            .button(RichText::new("Delete space").color(BRICK))
            .clicked()
        {
            actions.push(Action::DeleteSpace(space.id));
            ui.close_menu();
        }
    } else if ui
        .button(RichText::new("Leave space").color(BRICK))
        .clicked()
    {
        actions.push(Action::LeaveSpace(space.id));
        ui.close_menu();
    }
}

// ---- Left pane: the rooms of a space, or your conversations ----

/// A full-width row. The highlight is inset from the pane edge while text keeps
/// one fixed left edge, so picking a row never moves its content.
fn nav_row(ui: &mut egui::Ui, height: f32, picked: bool) -> (Rect, egui::Response) {
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
    let bg = r.shrink2(vec2(8.0, 1.0));
    if picked {
        ui.painter().rect_filled(bg, CornerRadius::same(8), PICKED);
    } else if resp.hovered() {
        ui.painter().rect_filled(bg, CornerRadius::same(8), BG1);
    }
    if resp.has_focus() {
        ui.painter().rect_stroke(
            bg,
            CornerRadius::same(8),
            stroke(1.5, ACCENT),
            StrokeKind::Inside,
        );
    }
    (r, resp.on_hover_cursor(egui::CursorIcon::PointingHand))
}

fn section_header(ui: &mut egui::Ui, title: &str, add_tip: Option<&str>) -> bool {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::hover());
    ui.painter().text(
        pos2(r.left() + 20.0, r.center().y + 2.0),
        Align2::LEFT_CENTER,
        title,
        semibold(12.5),
        MUTED,
    );
    let Some(tip) = add_tip else {
        return false;
    };
    let btn = Rect::from_center_size(pos2(r.right() - 24.0, r.center().y + 2.0), vec2(24.0, 24.0));
    let resp = ui
        .interact(btn, ui.id().with(title), Sense::click())
        .on_hover_text(tip);
    let color = if resp.hovered() { ACCENT_HI } else { FAINT };
    if resp.hovered() {
        ui.painter().rect_filled(btn, CornerRadius::same(6), BG1);
    }
    let c = btn.center();
    ui.painter().line_segment(
        [pos2(c.x - 5.0, c.y), pos2(c.x + 5.0, c.y)],
        stroke(1.6, color),
    );
    ui.painter().line_segment(
        [pos2(c.x, c.y - 5.0), pos2(c.x, c.y + 5.0)],
        stroke(1.6, color),
    );
    resp.clicked()
}

/// A speech bubble: the mark of a text room.
fn icon_bubble(p: &egui::Painter, c: egui::Pos2, color: egui::Color32) {
    let body = Rect::from_center_size(pos2(c.x, c.y - 1.0), vec2(13.0, 10.0));
    p.rect_stroke(
        body,
        CornerRadius::same(4),
        stroke(1.5, color),
        StrokeKind::Middle,
    );
    p.add(egui::Shape::convex_polygon(
        vec![
            pos2(c.x - 3.5, body.bottom() - 0.5),
            pos2(c.x + 0.5, body.bottom() - 0.5),
            pos2(c.x - 4.0, body.bottom() + 3.5),
        ],
        color,
        egui::Stroke::NONE,
    ));
}

/// The pane's title block: a name and one line about it.
fn pane_header(ui: &mut egui::Ui, title: &str, sub: &str, clickable: bool) -> egui::Response {
    let sense = if clickable {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (h, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 66.0), sense);
    let hot = clickable && resp.hovered();
    let p = ui.painter();
    if hot {
        p.rect_filled(h, CornerRadius::ZERO, BG1);
    }
    let name = fit(ui, title, bold(16.0), h.width() - 64.0);
    p.text(
        pos2(h.left() + 20.0, h.center().y - 9.0),
        Align2::LEFT_CENTER,
        name,
        bold(16.0),
        TEXT,
    );
    p.text(
        pos2(h.left() + 20.0, h.center().y + 11.0),
        Align2::LEFT_CENTER,
        sub,
        regular(12.5),
        FAINT,
    );
    if clickable {
        let c = pos2(h.right() - 26.0, h.center().y);
        let col = if hot { TEXT } else { MUTED };
        p.line_segment(
            [pos2(c.x - 5.0, c.y - 2.5), pos2(c.x, c.y + 2.5)],
            stroke(1.6, col),
        );
        p.line_segment(
            [pos2(c.x, c.y + 2.5), pos2(c.x + 5.0, c.y - 2.5)],
            stroke(1.6, col),
        );
    }
    p.hline(h.x_range(), h.bottom() - 0.5, stroke(1.0, EDGE));
    if clickable {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    }
}

fn sidebar(app: &HearthApp, ctx: &egui::Context, actions: &mut Vec<Action>) {
    let s = app.sess.as_ref().expect("session");
    egui::SidePanel::left("nav")
        .exact_width(NAV_W)
        .resizable(false)
        .show_separator_line(false)
        .frame(pane(RAIL))
        .show(ctx, |ui| {
            edge_line(ui, Align2::RIGHT_CENTER);
            match s.current_space() {
                Some(space) => {
                    let online = space
                        .members
                        .iter()
                        .filter(|id| s.users.get(id).is_some_and(|u| u.online))
                        .count();
                    let sub = format!(
                        "{} {} · {online} online",
                        space.members.len(),
                        if space.members.len() == 1 {
                            "member"
                        } else {
                            "members"
                        }
                    );
                    let resp = pane_header(ui, &space.name, &sub, true);
                    let popup = ui.make_persistent_id(("space-menu", space.id));
                    if resp.clicked() {
                        ui.memory_mut(|m| m.toggle_popup(popup));
                    }
                    let width = resp.rect.width() - 24.0;
                    egui::popup::popup_below_widget(
                        ui,
                        popup,
                        &resp,
                        egui::PopupCloseBehavior::CloseOnClick,
                        |ui| {
                            ui.set_min_width(width);
                            space_menu(ui, s, space, actions);
                        },
                    );
                }
                None => {
                    let n = s.dm_peers.len();
                    let sub = match n {
                        0 => "Nobody yet".to_string(),
                        1 => "1 conversation".to_string(),
                        n => format!("{n} conversations"),
                    };
                    pane_header(ui, "Messages", &sub, false);
                }
            }

            if s.my_voice().is_some() {
                egui::TopBottomPanel::bottom("voice-dock")
                    .frame(Frame::new())
                    .show_separator_line(false)
                    .show_inside(ui, |ui| voice_dock(app, ui, actions));
            } else if let Some(problem) = &app.voice_problem {
                egui::TopBottomPanel::bottom("voice-problem")
                    .frame(Frame::new().inner_margin(Margin::symmetric(20, 12)))
                    .show_separator_line(false)
                    .show_inside(ui, |ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(problem).font(regular(12.5)).color(BRICK),
                            )
                            .wrap(),
                        );
                    });
            }

            egui::ScrollArea::vertical()
                .auto_shrink([false; 2])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.add_space(10.0);
                    match s.current_space() {
                        Some(space) => space_rooms(app, s, space, ui, actions),
                        None => dm_list(s, ui, actions),
                    }
                    ui.add_space(12.0);
                });
        });
}

fn space_rooms(
    app: &HearthApp,
    s: &Session,
    space: &hearth_proto::Space,
    ui: &mut egui::Ui,
    actions: &mut Vec<Action>,
) {
    let owner = s.owns(space.id);

    // A space of one: the next step is bringing people in.
    if space.members.len() == 1 {
        let (r, resp) = nav_row(ui, 40.0, false);
        let p = ui.painter();
        let c = pos2(r.left() + 30.0, r.center().y);
        p.circle_filled(c, 9.0, ACCENT);
        p.line_segment(
            [pos2(c.x - 4.0, c.y), pos2(c.x + 4.0, c.y)],
            stroke(1.8, ON_ACCENT),
        );
        p.line_segment(
            [pos2(c.x, c.y - 4.0), pos2(c.x, c.y + 4.0)],
            stroke(1.8, ON_ACCENT),
        );
        p.text(
            pos2(r.left() + 48.0, r.center().y),
            Align2::LEFT_CENTER,
            "Invite people",
            semibold(14.5),
            ACCENT_HI,
        );
        if resp.clicked() {
            actions.push(Action::Invite(space.id));
        }
        ui.add_space(8.0);
    }

    if section_header(ui, "Rooms", owner.then_some("Create a room")) {
        actions.push(Action::Create(space.id, ChannelKind::Text));
    }
    for ch in s
        .channels_in(space.id)
        .filter(|c| c.kind == ChannelKind::Text)
    {
        let view = View::Channel(ch.id);
        let picked = s.view == view;
        let unread = s.unread.contains(&view);
        let (r, resp) = nav_row(ui, 36.0, picked);
        let p = ui.painter();
        icon_bubble(
            p,
            pos2(r.left() + 30.0, r.center().y),
            if picked { ACCENT_HI } else { FAINT },
        );
        let font = if unread || picked {
            semibold(14.5)
        } else {
            regular(14.5)
        };
        p.text(
            pos2(r.left() + 48.0, r.center().y),
            Align2::LEFT_CENTER,
            fit(ui, &ch.name, font.clone(), r.width() - 84.0),
            font,
            if picked || unread { TEXT } else { MUTED },
        );
        if unread {
            p.circle_filled(pos2(r.right() - 22.0, r.center().y), 3.5, ACCENT);
        }
        if resp.clicked() {
            actions.push(Action::Open(view));
        }
        room_menu(resp, owner, ch.id, actions);
    }

    ui.add_space(16.0);
    if section_header(ui, "Voice rooms", owner.then_some("Create a voice room")) {
        actions.push(Action::Create(space.id, ChannelKind::Voice));
    }
    let my_voice = s.my_voice_channel();
    for ch in s
        .channels_in(space.id)
        .filter(|c| c.kind == ChannelKind::Voice)
    {
        let here = my_voice == Some(ch.id);
        let mut people: Vec<_> = s
            .voice_states
            .values()
            .filter(|v| v.channel_id == ch.id)
            .collect();
        people.sort_by_key(|v| s.user_name(v.user_id).to_lowercase());
        let tall = !people.is_empty();
        let (r, resp) = nav_row(ui, if tall { 60.0 } else { 36.0 }, here);
        let p = ui.painter();
        let top = if tall { r.top() + 19.0 } else { r.center().y };
        icon_speaker(
            p,
            pos2(r.left() + 30.0, top),
            if here { GREEN } else { FAINT },
        );
        p.text(
            pos2(r.left() + 48.0, top),
            Align2::LEFT_CENTER,
            fit(ui, &ch.name, regular(14.5), r.width() - 84.0),
            regular(14.5),
            if here { TEXT } else { MUTED },
        );
        if tall {
            p.text(
                pos2(r.right() - 22.0, top),
                Align2::RIGHT_CENTER,
                people.len().to_string(),
                semibold(12.5),
                FAINT,
            );
            // Who is in: overlapping faces, then their names.
            let y = r.top() + 42.0;
            let mut x = r.left() + 54.0;
            let shown = people.len().min(5);
            for v in people.iter().take(shown) {
                let name = s.user_name(v.user_id);
                let c = pos2(x, y);
                p.circle_filled(c, 11.0, if here { PICKED } else { RAIL });
                avatar(
                    p,
                    c,
                    9.0,
                    v.user_id,
                    &name,
                    app.is_speaking(v.user_id) && !v.muted,
                );
                x += 16.0;
            }
            let names = people
                .iter()
                .map(|v| s.user_name(v.user_id))
                .collect::<Vec<_>>()
                .join(", ");
            let left = x + 6.0;
            p.text(
                pos2(left, y),
                Align2::LEFT_CENTER,
                fit(ui, &names, regular(12.5), r.right() - 20.0 - left),
                regular(12.5),
                FAINT,
            );
        }
        let resp = resp.on_hover_text(if here { "You're here" } else { "Join voice" });
        if resp.clicked() {
            actions.push(Action::Join(ch.id));
        }
        room_menu(resp, owner, ch.id, actions);
    }
}

fn dm_list(s: &Session, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    if s.dm_peers.is_empty() {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add_space(20.0);
            ui.add(
                egui::Label::new(
                    RichText::new(
                        "No conversations yet. Open a space and click someone in People.",
                    )
                    .font(regular(12.5))
                    .color(FAINT),
                )
                .wrap(),
            );
        });
    }
    for &peer in &s.dm_peers {
        let Some(u) = s.users.get(&peer) else {
            continue;
        };
        let view = View::Dm(peer);
        let picked = s.view == view;
        let unread = s.unread.contains(&view);
        let (r, resp) = nav_row(ui, 44.0, picked);
        let p = ui.painter();
        let c = pos2(r.left() + 34.0, r.center().y);
        avatar(p, c, 14.0, u.id, &u.name, false);
        presence_dot(p, c, 14.0, u.online, if picked { PICKED } else { RAIL });
        p.text(
            pos2(r.left() + 58.0, r.center().y),
            Align2::LEFT_CENTER,
            &u.name,
            if unread || picked {
                semibold(14.5)
            } else {
                regular(14.5)
            },
            if picked || unread { TEXT } else { MUTED },
        );
        if unread {
            p.circle_filled(pos2(r.right() - 22.0, r.center().y), 3.5, ACCENT);
        }
        if resp.clicked() {
            actions.push(Action::Open(view));
        }
    }
}

fn room_menu(resp: egui::Response, owner: bool, id: ChannelId, actions: &mut Vec<Action>) {
    if !owner {
        return;
    }
    resp.context_menu(|ui| {
        if ui
            .button(RichText::new("Delete room").color(BRICK))
            .clicked()
        {
            actions.push(Action::Delete(id));
            ui.close_menu();
        }
    });
}

fn presence_dot(
    p: &egui::Painter,
    center: egui::Pos2,
    radius: f32,
    online: bool,
    ground: egui::Color32,
) {
    let c = center + vec2(radius * 0.72, radius * 0.72);
    p.circle_filled(c, 5.0, ground);
    if online {
        p.circle_filled(c, 3.5, GREEN);
    } else {
        p.circle_stroke(c, 2.8, stroke(1.4, FAINT));
    }
}

// ---- Right pane: the people of a space, and how loud each one is for you ----

/// A speaker with its sound waves, or struck through when you silenced someone.
fn icon_sound(p: &egui::Painter, c: egui::Pos2, color: egui::Color32, off: bool) {
    icon_speaker(p, c, color);
    if off {
        p.line_segment(
            [pos2(c.x - 8.0, c.y + 8.0), pos2(c.x + 8.0, c.y - 8.0)],
            stroke(4.0, BG1),
        );
        p.line_segment(
            [pos2(c.x - 8.0, c.y + 8.0), pos2(c.x + 8.0, c.y - 8.0)],
            stroke(1.6, color),
        );
    }
}

/// How loud someone plays for you, 0–200 %. Only this computer hears the change.
fn volume_slider(ui: &mut egui::Ui, user: UserId, audio: PeerAudio, actions: &mut Vec<Action>) {
    let mut vol = audio.volume;
    ui.spacing_mut().slider_width = (ui.available_width() - 48.0).max(60.0);
    let resp = ui
        .add_enabled(
            !audio.muted,
            egui::Slider::new(&mut vol, 0.0..=2.0).show_value(false),
        )
        .on_hover_text("Volume, only for you. Double-click for 100 %.");
    let resp = if resp.double_clicked() {
        vol = 1.0;
        resp.on_hover_text("")
    } else {
        resp
    };
    // A little pull towards 100 %, so it is easy to land on.
    if (vol - 1.0).abs() < 0.04 {
        vol = 1.0;
    }
    ui.label(
        RichText::new(format!("{:.0} %", vol * 100.0))
            .font(regular(12.5))
            .color(if audio.muted { FAINT } else { MUTED }),
    );
    if vol != audio.volume {
        actions.push(Action::PeerAudio(
            user,
            PeerAudio {
                volume: vol,
                ..audio
            },
        ));
    }
    if resp.drag_stopped() || resp.double_clicked() || (resp.changed() && !resp.dragged()) {
        actions.push(Action::SaveConfig);
    }
}

fn mute_toggle(ui: &mut egui::Ui, user: UserId, audio: PeerAudio, actions: &mut Vec<Action>) {
    let off = audio.muted;
    if icon_button(
        ui,
        if off { "Unmute for me" } else { "Mute for me" },
        off,
        |p, c, col| icon_sound(p, c, if off { BRICK } else { col }, off),
    )
    .clicked()
    {
        actions.push(Action::PeerAudio(
            user,
            PeerAudio {
                muted: !off,
                ..audio
            },
        ));
        actions.push(Action::SaveConfig);
    }
}

fn people(app: &HearthApp, ctx: &egui::Context, actions: &mut Vec<Action>) {
    let s = app.sess.as_ref().expect("session");
    let Some(space) = s.current_space() else {
        return;
    };
    let i_own = space.owner_id == s.me.id;
    egui::SidePanel::right("people")
        .exact_width(280.0)
        .resizable(false)
        .show_separator_line(false)
        .frame(pane(RAIL))
        .show(ctx, |ui| {
            edge_line(ui, Align2::LEFT_CENTER);
            pane_header(ui, "People", "Volume and mute here are only for you", false);
            egui::ScrollArea::vertical()
                .auto_shrink([false; 2])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.add_space(10.0);

                    // The voice room you are in, if it is in this space: everyone in it
                    // with their own volume.
                    if let Some(mine) = s.my_voice().filter(|v| v.space_id == space.id) {
                        let room = s
                            .channel(mine.channel_id)
                            .map(|c| c.name.clone())
                            .unwrap_or_default();
                        section_header(ui, &format!("In {room}"), None);
                        let mut here: Vec<_> = s
                            .voice_states
                            .values()
                            .filter(|v| v.channel_id == mine.channel_id)
                            .collect();
                        here.sort_by_key(|v| {
                            (v.user_id != s.me.id, s.user_name(v.user_id).to_lowercase())
                        });
                        for v in here {
                            voice_card(app, s, ui, v, actions);
                        }
                        ui.add_space(14.0);
                    }

                    let mut everyone: Vec<_> = space
                        .members
                        .iter()
                        .filter_map(|id| s.users.get(id))
                        .collect();
                    everyone.sort_by_key(|u| u.name.to_lowercase());
                    let (online, offline): (Vec<_>, Vec<_>) =
                        everyone.into_iter().partition(|u| u.online);
                    for (title, list) in [("Online", online), ("Offline", offline)] {
                        if list.is_empty() {
                            continue;
                        }
                        section_header(ui, &format!("{title} · {}", list.len()), None);
                        for u in list {
                            member_row(app, s, space, i_own, ui, u, actions);
                        }
                        ui.add_space(14.0);
                    }
                });
        });
}

/// Someone in your voice room: face, name, and their volume for you.
fn voice_card(
    app: &HearthApp,
    s: &Session,
    ui: &mut egui::Ui,
    v: &hearth_proto::VoiceState,
    actions: &mut Vec<Action>,
) {
    let me = v.user_id == s.me.id;
    let name = s.user_name(v.user_id);
    let audio = app.peer_audio(v.user_id);
    let speaking = app.is_speaking(v.user_id) && !v.muted && !(audio.muted && !me);
    Frame::new()
        .fill(BG1)
        .stroke(stroke(
            1.0,
            if speaking {
                GREEN.gamma_multiply(0.5)
            } else {
                EDGE
            },
        ))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin {
            left: 10,
            right: 6,
            top: 8,
            bottom: 6,
        })
        .outer_margin(Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = vec2(6.0, 2.0);
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(32.0, 32.0), Sense::hover());
                avatar(ui.painter(), r.center(), 14.0, v.user_id, &name, speaking);
                ui.add_space(2.0);
                let label = if me {
                    format!("{name} (you)")
                } else {
                    name.clone()
                };
                ui.add(
                    egui::Label::new(
                        RichText::new(label)
                            .font(semibold(14.5))
                            .color(if audio.muted && !me { FAINT } else { TEXT }),
                    )
                    .truncate(),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_space(6.0);
                    if v.deafened {
                        let (r, _) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::hover());
                        icon_headphones(ui.painter(), r.center(), FAINT, true);
                    }
                    if v.muted {
                        let (r, _) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::hover());
                        icon_mic(ui.painter(), r.center(), FAINT, true);
                    }
                });
            });
            if !me {
                ui.horizontal(|ui| {
                    mute_toggle(ui, v.user_id, audio, actions);
                    volume_slider(ui, v.user_id, audio, actions);
                });
            }
        });
}

fn member_row(
    app: &HearthApp,
    s: &Session,
    space: &hearth_proto::Space,
    i_own: bool,
    ui: &mut egui::Ui,
    u: &hearth_proto::User,
    actions: &mut Vec<Action>,
) {
    let me = u.id == s.me.id;
    let audio = app.peer_audio(u.id);
    let (r, resp) = nav_row(ui, 44.0, false);
    let p = ui.painter();
    let c = pos2(r.left() + 34.0, r.center().y);
    avatar(p, c, 15.0, u.id, &u.name, false);
    if !u.online {
        p.circle_filled(c, 15.5, RAIL.gamma_multiply(0.55));
    }
    presence_dot(p, c, 15.0, u.online, RAIL);
    let mut right = r.right() - 22.0;
    if audio.muted && !me {
        icon_sound(p, pos2(right - 6.0, r.center().y), BRICK, true);
        right -= 26.0;
    } else if s.voice_states.contains_key(&u.id) {
        icon_speaker(p, pos2(right - 6.0, r.center().y), GREEN);
        right -= 26.0;
    }
    if u.id == space.owner_id {
        let g = p.layout_no_wrap("owner".into(), semibold(12.5), ACCENT);
        right -= g.size().x;
        p.galley(pos2(right, r.center().y - g.size().y / 2.0), g, ACCENT);
        right -= 8.0;
    }
    let label = if me {
        format!("{} (you)", u.name)
    } else {
        u.name.clone()
    };
    p.text(
        pos2(r.left() + 58.0, r.center().y),
        Align2::LEFT_CENTER,
        fit(ui, &label, regular(14.5), right - r.left() - 58.0),
        regular(14.5),
        if u.online { TEXT } else { FAINT },
    );
    if me {
        return;
    }
    let popup = ui.make_persistent_id(("member", u.id));
    if resp.clicked() {
        ui.memory_mut(|m| m.toggle_popup(popup));
    }
    egui::popup::popup_below_widget(
        ui,
        popup,
        &resp,
        egui::PopupCloseBehavior::CloseOnClickOutside,
        |ui| {
            ui.set_min_width(236.0);
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.label(RichText::new(&u.name).font(semibold(14.5)).color(TEXT));
            if ui.button(format!("Message {}", u.name)).clicked() {
                actions.push(Action::Open(View::Dm(u.id)));
                ui.memory_mut(|m| m.close_popup());
            }
            ui.separator();
            ui.label(
                RichText::new("Volume, only for you")
                    .font(regular(12.5))
                    .color(FAINT),
            );
            ui.horizontal(|ui| {
                mute_toggle(ui, u.id, audio, actions);
                volume_slider(ui, u.id, audio, actions);
            });
            if i_own {
                ui.separator();
                if ui
                    .button(RichText::new(format!("Remove from {}", space.name)).color(BRICK))
                    .clicked()
                {
                    actions.push(Action::Kick(space.id, u.id));
                    ui.memory_mut(|m| m.close_popup());
                }
            }
        },
    );
}

struct Line<'a> {
    author: UserId,
    content: &'a str,
    ts: i64,
}

fn local(ts: i64) -> chrono::DateTime<Local> {
    Local
        .timestamp_millis_opt(ts)
        .single()
        .unwrap_or_else(Local::now)
}

fn day_label(ts: i64) -> String {
    let d = local(ts).date_naive();
    let today = Local::now().date_naive();
    if d == today {
        "Today".into()
    } else if today.pred_opt() == Some(d) {
        "Yesterday".into()
    } else {
        local(ts).format("%A, %B %-d, %Y").to_string()
    }
}

fn time_label(ts: i64) -> String {
    let t = local(ts);
    let today = Local::now().date_naive();
    if t.date_naive() == today {
        t.format("%H:%M").to_string()
    } else if today.pred_opt() == Some(t.date_naive()) {
        format!("Yesterday {}", t.format("%H:%M"))
    } else {
        t.format("%b %-d, %H:%M").to_string()
    }
}

fn center(app: &mut HearthApp, ctx: &egui::Context, actions: &mut Vec<Action>) {
    if app.sess.as_ref().is_some_and(|s| s.view == View::Empty) {
        empty_center(app, ctx, actions);
        return;
    }
    let reconnecting = app.reconnect_at.is_some();
    let show_members = app.cfg.show_members;
    let s = app.sess.as_mut().expect("session");
    let view = s.view;
    let space_name = s.current_space().map(|sp| sp.name.clone());
    let (title, is_dm, peer_online) = match view {
        View::Channel(id) => (
            s.channel(id).map(|c| c.name.clone()).unwrap_or_default(),
            false,
            false,
        ),
        View::Dm(id) => (
            s.user_name(id),
            true,
            s.users.get(&id).is_some_and(|u| u.online),
        ),
        View::Empty => unreachable!("handled above"),
    };

    egui::CentralPanel::default()
        .frame(pane(BG1))
        .show(ctx, |ui| {
            // Header
            let head = egui::TopBottomPanel::top("head")
                .exact_height(66.0)
                .show_separator_line(false)
                .frame(Frame::new().inner_margin(Margin {
                    left: 22,
                    right: 14,
                    top: 0,
                    bottom: 0,
                }))
                .show_inside(ui, |ui| {
                    ui.horizontal_centered(|ui| {
                        ui.spacing_mut().item_spacing.x = 12.0;
                        let (r, _) = ui.allocate_exact_size(vec2(36.0, 36.0), Sense::hover());
                        match view {
                            View::Dm(id) => {
                                avatar(ui.painter(), r.center(), 16.0, id, &title, false)
                            }
                            _ => {
                                ui.painter().circle_filled(r.center(), 18.0, BG2);
                                icon_bubble(ui.painter(), r.center() + vec2(0.0, 1.0), ACCENT_HI);
                            }
                        }
                        // Title and line below sit on the same centre as the left
                        // pane's header, so the two headers read as one band.
                        let w = (ui.available_width() - 48.0).max(40.0);
                        let (t, _) = ui.allocate_exact_size(vec2(w, 40.0), Sense::hover());
                        let p = ui.painter();
                        p.text(
                            pos2(t.left(), t.center().y - 9.0),
                            Align2::LEFT_CENTER,
                            fit(ui, &title, bold(16.0), w),
                            bold(16.0),
                            TEXT,
                        );
                        let (sub, color) = if is_dm {
                            (
                                if peer_online { "Online" } else { "Offline" }.to_string(),
                                if peer_online { GREEN } else { FAINT },
                            )
                        } else {
                            (
                                space_name
                                    .as_ref()
                                    .map(|sp| format!("Room in {sp}"))
                                    .unwrap_or_default(),
                                FAINT,
                            )
                        };
                        p.text(
                            pos2(t.left(), t.center().y + 11.0),
                            Align2::LEFT_CENTER,
                            sub,
                            regular(12.5),
                            color,
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if is_dm {
                                return;
                            }
                            let tip = if show_members {
                                "Hide people"
                            } else {
                                "Show people"
                            };
                            if icon_button(ui, tip, show_members, icon_people).clicked() {
                                actions.push(Action::ToggleMembers);
                            }
                        });
                    });
                });
            let hr = head.response.rect;
            ui.painter()
                .hline(hr.x_range(), hr.bottom() - 0.5, stroke(1.0, EDGE));

            if reconnecting {
                egui::TopBottomPanel::top("banner")
                    .show_separator_line(false)
                    .frame(
                        Frame::new()
                            .fill(egui::Color32::from_rgb(0x3A, 0x1F, 0x1A))
                            .inner_margin(Margin::symmetric(22, 8)),
                    )
                    .show_inside(ui, |ui| {
                        ui.label(
                            RichText::new("Connection lost. Reconnecting…")
                                .font(semibold(12.5))
                                .color(TEXT),
                        );
                    });
            }

            // Composer: one rounded field with its send button inside.
            egui::TopBottomPanel::bottom("composer")
                .show_separator_line(false)
                .frame(Frame::new().inner_margin(Margin {
                    left: 18,
                    right: 18,
                    top: 8,
                    bottom: 16,
                }))
                .show_inside(ui, |ui| {
                    let hint = format!("Message {title}");
                    let draft = s.drafts.entry(view).or_default();
                    let over = draft.chars().count() > MAX_MESSAGE_CHARS;
                    let ready = !draft.trim().is_empty() && !over;
                    Frame::new()
                        .fill(BG2)
                        .corner_radius(CornerRadius::same(22))
                        .stroke(stroke(1.0, if over { BRICK } else { EDGE }))
                        .inner_margin(Margin {
                            left: 18,
                            right: 5,
                            top: 5,
                            bottom: 5,
                        })
                        .show(ui, |ui| {
                            ui.with_layout(Layout::left_to_right(Align::Max), |ui| {
                                let resp = ui.add(
                                    TextEdit::multiline(draft)
                                        .id(Id::new("composer"))
                                        .frame(false)
                                        .margin(Margin::symmetric(0, 7))
                                        .desired_rows(1)
                                        .desired_width(ui.available_width() - 46.0)
                                        .font(regular(14.5))
                                        .hint_text(RichText::new(hint).color(FAINT))
                                        .return_key(Some(KeyboardShortcut::new(
                                            Modifiers::SHIFT,
                                            Key::Enter,
                                        ))),
                                );
                                if s.focus_composer {
                                    resp.request_focus();
                                    s.focus_composer = false;
                                }
                                if resp.has_focus()
                                    && ui.input(|i| i.key_pressed(Key::Enter) && !i.modifiers.shift)
                                {
                                    actions.push(Action::Send);
                                }
                                if send_button(ui, ready).clicked() && ready {
                                    actions.push(Action::Send);
                                }
                            });
                        });
                    let n = s.drafts.get(&view).map(|d| d.chars().count()).unwrap_or(0);
                    if n > MAX_MESSAGE_CHARS - 200 {
                        ui.label(
                            RichText::new(format!("{n} / {MAX_MESSAGE_CHARS}"))
                                .font(regular(12.5))
                                .color(if n > MAX_MESSAGE_CHARS { BRICK } else { FAINT }),
                        );
                    }
                });

            // Messages
            egui::CentralPanel::default()
                .frame(Frame::new())
                .show_inside(ui, |ui| {
                    let (lines, more, loading): (Vec<Line>, bool, bool) = match view {
                        View::Channel(id) => match s.messages.get(&id) {
                            Some(f) => (
                                f.items
                                    .iter()
                                    .map(|m| Line {
                                        author: m.author_id,
                                        content: &m.content,
                                        ts: m.ts,
                                    })
                                    .collect(),
                                f.more,
                                f.loading,
                            ),
                            None => (Vec::new(), false, true),
                        },
                        View::Dm(id) => match s.dms.get(&id) {
                            Some(f) => (
                                f.items
                                    .iter()
                                    .map(|m| Line {
                                        author: m.from,
                                        content: &m.content,
                                        ts: m.ts,
                                    })
                                    .collect(),
                                f.more,
                                f.loading,
                            ),
                            None => (Vec::new(), false, true),
                        },
                        View::Empty => (Vec::new(), false, false),
                    };
                    egui::ScrollArea::vertical()
                        .id_salt(("feed", view))
                        .stick_to_bottom(true)
                        .auto_shrink([false; 2])
                        .show(ui, |ui| {
                            Frame::new()
                                .inner_margin(Margin {
                                    left: 0,
                                    right: 6,
                                    top: 12,
                                    bottom: 12,
                                })
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    if more {
                                        ui.horizontal(|ui| {
                                            ui.add_space(22.0);
                                            let label = if loading {
                                                "Loading…"
                                            } else {
                                                "Load older messages"
                                            };
                                            if ui
                                                .add_enabled(!loading, egui::Button::new(label))
                                                .clicked()
                                            {
                                                actions.push(Action::LoadOlder);
                                            }
                                        });
                                        ui.add_space(8.0);
                                    } else if !loading {
                                        intro(ui, view, &title);
                                    }
                                    feed(ui, s, &lines);
                                });
                        });
                });
        });
}

/// A round send button; ember once there is something to send.
fn send_button(ui: &mut egui::Ui, ready: bool) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(vec2(36.0, 36.0), Sense::click());
    let p = ui.painter();
    let c = r.center();
    let fill = match (ready, resp.hovered()) {
        (true, true) => ACCENT_HI,
        (true, false) => ACCENT,
        (false, _) => BG3,
    };
    p.circle_filled(c, 18.0, fill);
    let ink = if ready { ON_ACCENT } else { FAINT };
    p.line_segment(
        [pos2(c.x, c.y + 7.0), pos2(c.x, c.y - 6.0)],
        stroke(2.0, ink),
    );
    p.line_segment(
        [pos2(c.x - 5.5, c.y - 0.5), pos2(c.x, c.y - 6.5)],
        stroke(2.0, ink),
    );
    p.line_segment(
        [pos2(c.x + 5.5, c.y - 0.5), pos2(c.x, c.y - 6.5)],
        stroke(2.0, ink),
    );
    if resp.has_focus() {
        p.circle_stroke(c, 19.5, stroke(1.5, ACCENT_HI));
    }
    let resp = resp.on_hover_text("Send (Enter)");
    if ready {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    }
}

fn intro(ui: &mut egui::Ui, view: View, title: &str) {
    ui.horizontal(|ui| {
        ui.add_space(24.0);
        ui.vertical(|ui| {
            ui.add_space(20.0);
            let (r, _) = ui.allocate_exact_size(vec2(64.0, 64.0), Sense::hover());
            let c = r.center();
            match view {
                View::Dm(id) => avatar(ui.painter(), c, 30.0, id, title, false),
                View::Channel(_) => {
                    let p = ui.painter();
                    p.circle_filled(c, 30.0, BG2);
                    let body = Rect::from_center_size(pos2(c.x, c.y - 2.0), vec2(30.0, 22.0));
                    p.rect_stroke(
                        body,
                        CornerRadius::same(8),
                        stroke(2.5, ACCENT_HI),
                        StrokeKind::Middle,
                    );
                    p.add(egui::Shape::convex_polygon(
                        vec![
                            pos2(c.x - 8.0, body.bottom() - 1.0),
                            pos2(c.x + 1.0, body.bottom() - 1.0),
                            pos2(c.x - 9.0, body.bottom() + 7.0),
                        ],
                        ACCENT_HI,
                        egui::Stroke::NONE,
                    ));
                }
                View::Empty => {}
            }
            ui.add_space(12.0);
            let (headline, sub) = match view {
                View::Channel(_) => (
                    format!("Welcome to {title}"),
                    format!("This is where {title} begins. Say hello."),
                ),
                View::Dm(_) => (
                    title.to_string(),
                    format!("Only you and {title} can read this conversation."),
                ),
                View::Empty => (String::new(), String::new()),
            };
            ui.label(RichText::new(headline).font(bold(24.0)).color(TEXT));
            ui.label(RichText::new(sub).font(regular(14.5)).color(MUTED));
            ui.add_space(8.0);
        });
    });
}

fn same_group(a: &Line, b: &Line) -> bool {
    const GROUP_GAP_MS: i64 = 5 * 60 * 1000;
    let (da, db) = (local(a.ts), local(b.ts));
    a.author == b.author
        && b.ts - a.ts < GROUP_GAP_MS
        && (da.year(), da.ordinal()) == (db.year(), db.ordinal())
}

/// Messages as bubbles: yours on the right in ember, everyone else's on the left
/// with their face beside the last bubble of a run.
fn feed(ui: &mut egui::Ui, s: &Session, lines: &[Line]) {
    ui.spacing_mut().item_spacing.y = 0.0;
    let full = ui.available_width();
    let max_w = (full * 0.66).clamp(200.0, 620.0);
    for (i, line) in lines.iter().enumerate() {
        let prev = i.checked_sub(1).map(|j| &lines[j]);
        let new_day = prev.is_none_or(|p| {
            let (a, b) = (local(p.ts), local(line.ts));
            (a.year(), a.ordinal()) != (b.year(), b.ordinal())
        });
        if new_day {
            day_divider(ui, &day_label(line.ts));
        }
        let first = prev.is_none_or(|p| !same_group(p, line));
        let last = lines.get(i + 1).is_none_or(|n| !same_group(line, n));
        let mine = line.author == s.me.id;
        ui.add_space(if first { 14.0 } else { 3.0 });
        if first {
            let (r, _) = ui.allocate_exact_size(vec2(full, 18.0), Sense::hover());
            let p = ui.painter();
            let y = r.center().y;
            if mine {
                p.text(
                    pos2(r.right() - 26.0, y),
                    Align2::RIGHT_CENTER,
                    time_label(line.ts),
                    regular(12.5),
                    FAINT,
                );
            } else {
                let name = s.user_name(line.author);
                let g = p.layout_no_wrap(name, semibold(12.5), avatar_color(line.author));
                let w = g.size().x;
                p.galley(
                    pos2(r.left() + 70.0, y - g.size().y / 2.0),
                    g,
                    avatar_color(line.author),
                );
                p.text(
                    pos2(r.left() + 70.0 + w + 8.0, y),
                    Align2::LEFT_CENTER,
                    time_label(line.ts),
                    regular(12.5),
                    FAINT,
                );
            }
            ui.add_space(4.0);
        }
        bubble(ui, s, line, mine, max_w, first, last);
    }
}

fn bubble(
    ui: &mut egui::Ui,
    s: &Session,
    line: &Line,
    mine: bool,
    max_w: f32,
    first: bool,
    last: bool,
) {
    const PAD: egui::Vec2 = egui::Vec2::new(14.0, 9.0);
    let galley = ui.painter().layout(
        line.content.to_string(),
        regular(14.5),
        TEXT,
        max_w - PAD.x * 2.0,
    );
    let size = galley.size() + PAD * 2.0;
    let row = ui.available_rect_before_wrap();
    let left = if mine {
        row.right() - 26.0 - size.x
    } else {
        row.left() + 64.0
    };
    let rect = Rect::from_min_size(pos2(left, row.top()), size);
    let (big, mid, tail) = (16, 6, 4);
    let corners = if mine {
        CornerRadius {
            nw: big,
            sw: big,
            ne: if first { big } else { mid },
            se: if last { tail } else { mid },
        }
    } else {
        CornerRadius {
            ne: big,
            se: big,
            nw: if first { big } else { mid },
            sw: if last { tail } else { mid },
        }
    };
    let p = ui.painter();
    p.rect_filled(rect, corners, if mine { MINE } else { BG2 });
    if !mine && last {
        let name = s.user_name(line.author);
        avatar(
            p,
            pos2(row.left() + 40.0, rect.bottom() - 14.0),
            13.0,
            line.author,
            &name,
            false,
        );
    }
    // The text sits in the bubble as a real label, so it can be selected and copied.
    ui.add_space(PAD.y);
    let text = Rect::from_min_size(rect.min + PAD, galley.size() + vec2(1.0, 0.0));
    ui.put(
        text,
        egui::Label::new(RichText::new(line.content).font(regular(14.5)).color(TEXT))
            .wrap()
            .selectable(true),
    );
    ui.add_space(PAD.y);
}

fn day_divider(ui: &mut egui::Ui, label: &str) {
    ui.add_space(18.0);
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::hover());
    let p = ui.painter();
    let g = p.layout_no_wrap(label.to_string(), semibold(12.5), MUTED);
    let pill = Rect::from_center_size(r.center(), g.size() + vec2(22.0, 8.0));
    p.rect_filled(pill, CornerRadius::same(12), BG2);
    p.galley(pill.min + vec2(11.0, 4.0), g, MUTED);
}

// ───────────────────────────── Modals ─────────────────────────────

fn modal_frame() -> Frame {
    card(BG2).inner_margin(Margin::same(28))
}

pub fn modals(app: &mut HearthApp, ctx: &egui::Context) {
    match std::mem::replace(&mut app.modal, Modal::None) {
        Modal::None => {}
        Modal::Settings => {
            if app.devices.is_none() {
                app.devices = Some(crate::voice::list_devices());
            }
            let mut open = true;
            // Escape while a keybind waits for keys cancels the bind, not the screen.
            let binding = app.binding.is_some();
            let resp = egui::Modal::new(Id::new("settings"))
                .frame(modal_frame())
                .show(ctx, |ui| {
                    ui.set_width(460.0);
                    // Taller than a small window: the screen scrolls inside the dialog.
                    let max = (ctx.screen_rect().height() - 120.0).max(240.0);
                    egui::ScrollArea::vertical()
                        .max_height(max)
                        .auto_shrink([false, true])
                        .show(ui, |ui| settings(app, ui, &mut open));
                });
            if resp.should_close() && !binding {
                open = false;
            }
            if open {
                app.modal = Modal::Settings;
            } else {
                app.binding = None;
            }
            // While a keybind records, the system lets go of every bind so its keys reach the window.
            let recording = app.binding.is_some();
            if recording != app.hotkeys.paused {
                app.hotkeys.paused = recording;
                if recording {
                    app.hotkeys.apply(None, None);
                } else {
                    app.apply_binds();
                }
            }
        }
        Modal::AddSpace {
            mut tab,
            mut name,
            mut code,
        } => {
            let mut result: Option<bool> = None;
            let resp = egui::Modal::new(Id::new("add-space"))
                .frame(modal_frame())
                .show(ctx, |ui| {
                    ui.set_width(400.0);
                    let tabs = ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let a = segment(ui, "Create a space", tab == AddTab::Create);
                        let b = segment(ui, "Join with a code", tab == AddTab::Join);
                        (a, b)
                    });
                    let (a, b) = tabs.inner;
                    let switched = a.clicked() || b.clicked();
                    if a.clicked() {
                        tab = AddTab::Create;
                    }
                    if b.clicked() {
                        tab = AddTab::Join;
                    }
                    ui.add_space(18.0);
                    let ready = match tab {
                        AddTab::Create => {
                            ui.label(
                                RichText::new("Make a space for your people")
                                    .font(bold(24.0))
                                    .color(TEXT),
                            );
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(
                                    "It starts with a text and a voice channel. Only people \
                                     you give the invite code to can find it.",
                                )
                                .font(regular(14.5))
                                .color(MUTED),
                            );
                            ui.add_space(14.0);
                            field_label(ui, "Space name");
                            let r = text_field(ui, &mut name, "e.g. Friday raids", false);
                            if switched
                                || !r.has_focus() && !ui.ctx().memory(|m| m.focused().is_some())
                            {
                                r.request_focus();
                            }
                            truncate_chars(&mut name, MAX_SPACE_NAME);
                            normalize_space_name(&name).is_some()
                        }
                        AddTab::Join => {
                            ui.label(
                                RichText::new("Join a friend's space")
                                    .font(bold(24.0))
                                    .color(TEXT),
                            );
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(
                                    "Ask someone in the space for its invite code. It's 8 \
                                     letters and digits, like k7m2-qx9p.",
                                )
                                .font(regular(14.5))
                                .color(MUTED),
                            );
                            ui.add_space(14.0);
                            field_label(ui, "Invite code");
                            let r = text_field(ui, &mut code, "k7m2-qx9p", false);
                            if switched
                                || !r.has_focus() && !ui.ctx().memory(|m| m.focused().is_some())
                            {
                                r.request_focus();
                            }
                            truncate_chars(&mut code, 24);
                            normalize_invite(&code).is_some()
                        }
                    };
                    ui.add_space(18.0);
                    ui.horizontal(|ui| {
                        let label = match tab {
                            AddTab::Create => "Create space",
                            AddTab::Join => "Join space",
                        };
                        if primary_button(ui, label, 150.0, ready).clicked()
                            || (ready && ui.input(|i| i.key_pressed(Key::Enter)))
                        {
                            result = Some(true);
                        }
                        if secondary_button(ui, "Cancel").clicked() {
                            result = Some(false);
                        }
                    });
                });
            match result {
                Some(true) => match tab {
                    AddTab::Create => app.send(ClientMsg::CreateSpace { name }),
                    AddTab::Join => app.send(ClientMsg::JoinSpace { invite: code }),
                },
                Some(false) => {}
                None if resp.should_close() => {}
                None => app.modal = Modal::AddSpace { tab, name, code },
            }
        }
        Modal::Invite(id) => {
            let Some((space_name, invite, owner)) = app.sess.as_ref().and_then(|s| {
                s.space(id)
                    .map(|sp| (sp.name.clone(), sp.invite.clone(), s.owns(id)))
            }) else {
                return;
            };
            let pretty = format!("{}-{}", &invite[..4], &invite[4..]);
            let mut close = false;
            let mut copied = false;
            let mut reset = false;
            let resp = egui::Modal::new(Id::new("invite"))
                .frame(modal_frame())
                .show(ctx, |ui| {
                    ui.set_width(420.0);
                    ui.label(
                        RichText::new(format!("Invite people to {space_name}"))
                            .font(bold(24.0))
                            .color(TEXT),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(
                            "Send this code to a friend. They click + in Hearth, choose \
                             Join with a code and paste it.",
                        )
                        .font(regular(14.5))
                        .color(MUTED),
                    );
                    ui.add_space(16.0);
                    Frame::new()
                        .fill(BG0)
                        .stroke(stroke(1.0, BORDER))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::symmetric(16, 10))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(&pretty)
                                        .font(egui::FontId::monospace(22.0))
                                        .color(TEXT),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if primary_button(ui, "Copy", 84.0, true).clicked() {
                                        copied = true;
                                    }
                                });
                            });
                        });
                    ui.add_space(14.0);
                    ui.horizontal(|ui| {
                        if owner {
                            ui.label(
                                RichText::new("Code shared with the wrong person?")
                                    .font(regular(12.5))
                                    .color(FAINT),
                            );
                            if text_link(ui, "Make a new one", 12.5)
                                .on_hover_text("The old code stops working at once")
                                .clicked()
                            {
                                reset = true;
                            }
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if secondary_button(ui, "Done").clicked() {
                                close = true;
                            }
                        });
                    });
                });
            if copied {
                ctx.copy_text(pretty);
                app.toast("Invite code copied.");
            }
            if reset {
                app.send(ClientMsg::ResetInvite { space_id: id });
            }
            if !close && !resp.should_close() {
                app.modal = Modal::Invite(id);
            }
        }
        Modal::CreateChannel {
            space,
            mut name,
            mut kind,
        } => {
            let mut result: Option<bool> = None;
            let resp = egui::Modal::new(Id::new("create"))
                .frame(modal_frame())
                .show(ctx, |ui| {
                    ui.set_width(380.0);
                    ui.label(RichText::new("Create a room").font(bold(24.0)).color(TEXT));
                    ui.add_space(14.0);
                    field_label(ui, "Type");
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if segment(ui, "Text", kind == ChannelKind::Text).clicked() {
                            kind = ChannelKind::Text;
                        }
                        if segment(ui, "Voice", kind == ChannelKind::Voice).clicked() {
                            kind = ChannelKind::Voice;
                        }
                    });
                    ui.add_space(10.0);
                    field_label(ui, "Name");
                    let r = text_field(
                        ui,
                        &mut name,
                        if kind == ChannelKind::Text {
                            "e.g. games"
                        } else {
                            "e.g. Late night"
                        },
                        false,
                    );
                    r.request_focus();
                    ui.add_space(18.0);
                    ui.horizontal(|ui| {
                        if primary_button(ui, "Create room", 160.0, !name.trim().is_empty())
                            .clicked()
                            || (ui.input(|i| i.key_pressed(Key::Enter)) && !name.trim().is_empty())
                        {
                            result = Some(true);
                        }
                        if secondary_button(ui, "Cancel").clicked() {
                            result = Some(false);
                        }
                    });
                });
            match result {
                Some(true) => app.send(ClientMsg::CreateChannel {
                    space_id: space,
                    name,
                    kind,
                }),
                Some(false) => {}
                None if resp.should_close() => {}
                None => app.modal = Modal::CreateChannel { space, name, kind },
            }
        }
        Modal::DeleteChannel(id) => {
            let name = app
                .sess
                .as_ref()
                .and_then(|s| s.channel(id))
                .map(|c| c.name.clone())
                .unwrap_or_default();
            match confirm(
                ctx,
                "delete-channel",
                &format!("Delete {name}?"),
                "Everyone loses the room and its messages. This can't be undone.",
                "Delete room",
            ) {
                Some(true) => app.send(ClientMsg::DeleteChannel { channel_id: id }),
                Some(false) => {}
                None => app.modal = Modal::DeleteChannel(id),
            }
        }
        Modal::LeaveSpace(id) => {
            let name = space_name(app, id);
            match confirm(
                ctx,
                "leave-space",
                &format!("Leave {name}?"),
                "You'll need a new invite code to come back. Your messages stay in the space.",
                "Leave space",
            ) {
                Some(true) => app.send(ClientMsg::LeaveSpace { space_id: id }),
                Some(false) => {}
                None => app.modal = Modal::LeaveSpace(id),
            }
        }
        Modal::DeleteSpace(id) => {
            let name = space_name(app, id);
            match confirm(
                ctx,
                "delete-space",
                &format!("Delete {name}?"),
                "Every channel and message in it is deleted for everyone, and its members are \
                 removed. This can't be undone.",
                "Delete space",
            ) {
                Some(true) => app.send(ClientMsg::DeleteSpace { space_id: id }),
                Some(false) => {}
                None => app.modal = Modal::DeleteSpace(id),
            }
        }
        Modal::Kick { space, user } => {
            let name = space_name(app, space);
            let who = app
                .sess
                .as_ref()
                .map(|s| s.user_name(user))
                .unwrap_or_default();
            match confirm(
                ctx,
                "kick",
                &format!("Remove {who} from {name}?"),
                "They lose access right away and can only come back with a new invite code. \
                 Make a new code if they still have the current one.",
                "Remove",
            ) {
                Some(true) => app.send(ClientMsg::Kick {
                    space_id: space,
                    user_id: user,
                }),
                Some(false) => {}
                None => app.modal = Modal::Kick { space, user },
            }
        }
        Modal::CertChanged { key, got } => {
            let mut result: Option<bool> = None;
            let resp = egui::Modal::new(Id::new("cert")).frame(modal_frame()).show(ctx, |ui| {
                ui.set_width(440.0);
                ui.label(RichText::new("Server identity changed").font(bold(24.0)).color(TEXT));
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!(
                        "{key} presented a different certificate than last time. That happens if the owner \
                         reinstalled the server, or if someone is intercepting your connection. \
                         Ask the owner for the fingerprint before you trust it."
                    ))
                    .font(regular(14.5))
                    .color(MUTED),
                );
                ui.add_space(8.0);
                field_label(ui, "New fingerprint (SHA-256)");
                ui.label(RichText::new(fingerprint_pretty(&got)).monospace().color(TEXT));
                ui.add_space(16.0);
                ui.horizontal(|ui| {
                    if ui.add(egui::Button::new("Cancel").min_size(vec2(96.0, 40.0))).clicked() {
                        result = Some(false);
                    }
                    let trust = egui::Button::new(RichText::new("Trust new identity").color(TEXT))
                        .fill(BG3)
                        .stroke(stroke(1.0, BRICK))
                        .min_size(vec2(170.0, 40.0));
                    if ui.add(trust).clicked() {
                        result = Some(true);
                    }
                });
            });
            match result {
                Some(true) => app.trust_new_certificate(ctx, key, got),
                Some(false) => {}
                None if resp.should_close() => {}
                None => app.modal = Modal::CertChanged { key, got },
            }
        }
    }
}

fn space_name(app: &HearthApp, id: SpaceId) -> String {
    app.sess
        .as_ref()
        .and_then(|s| s.space(id))
        .map(|s| s.name.clone())
        .unwrap_or_default()
}

fn truncate_chars(s: &mut String, max: usize) {
    if let Some((i, _)) = s.char_indices().nth(max) {
        s.truncate(i);
    }
}

/// Quiet button for the second choice in a dialog.
fn secondary_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(label).font(semibold(14.5)).color(TEXT))
            .fill(BG3)
            .stroke(egui::Stroke::NONE)
            .corner_radius(CornerRadius::same(8))
            .min_size(vec2(96.0, 40.0)),
    )
}

/// One half of a two-way switch.
fn segment(ui: &mut egui::Ui, label: &str, on: bool) -> egui::Response {
    let resp = ui.add(
        egui::Button::new(RichText::new(label).font(semibold(14.5)).color(if on {
            TEXT
        } else {
            MUTED
        }))
        .fill(if on { BG3 } else { BG2 })
        .stroke(stroke(1.0, if on { ACCENT } else { BORDER }))
        .corner_radius(CornerRadius::same(8))
        .min_size(vec2(0.0, 36.0)),
    );
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A yes-or-no dialog for something that can't be taken back. `Some(true)` confirms,
/// `Some(false)` or a click outside cancels, `None` keeps it open.
fn confirm(ctx: &egui::Context, id: &str, title: &str, body: &str, action: &str) -> Option<bool> {
    let mut result = None;
    let resp = egui::Modal::new(Id::new(id))
        .frame(modal_frame())
        .show(ctx, |ui| {
            ui.set_width(400.0);
            ui.add(egui::Label::new(RichText::new(title).font(bold(24.0)).color(TEXT)).wrap());
            ui.add_space(4.0);
            ui.add(egui::Label::new(RichText::new(body).font(regular(14.5)).color(MUTED)).wrap());
            ui.add_space(18.0);
            ui.horizontal(|ui| {
                let del = egui::Button::new(RichText::new(action).font(semibold(14.5)).color(TEXT))
                    .fill(BRICK)
                    .stroke(egui::Stroke::NONE)
                    .corner_radius(CornerRadius::same(8))
                    .min_size(vec2(140.0, 40.0));
                if ui.add(del).clicked() {
                    result = Some(true);
                }
                if secondary_button(ui, "Cancel").clicked() {
                    result = Some(false);
                }
            });
        });
    if result.is_none() && resp.should_close() {
        result = Some(false);
    }
    result
}

/// The centre of the window when there is nothing to read: a welcome for new
/// accounts, the empty home screen, or a space without text channels.
fn empty_center(app: &HearthApp, ctx: &egui::Context, actions: &mut Vec<Action>) {
    let s = app.sess.as_ref().expect("session");
    let (title, body, buttons): (String, String, Vec<(&str, Action)>) = match s.current_space() {
        Some(space) if s.owns(space.id) => (
            "No rooms yet".into(),
            "Add one so your space has somewhere to talk.".into(),
            vec![("Create a room", Action::Create(space.id, ChannelKind::Text))],
        ),
        Some(_) => (
            "Nothing to read here yet".into(),
            "The owner hasn't made a room to write in yet. Voice rooms are on the left.".into(),
            Vec::new(),
        ),
        None if s.spaces.is_empty() => (
            format!("Welcome to Hearth, {}", s.me.name),
            "Spaces are where you and your friends talk. Make your own, or join one with \
             an invite code from a friend."
                .into(),
            vec![
                ("Create a space", Action::AddSpace(AddTab::Create)),
                ("Join with a code", Action::AddSpace(AddTab::Join)),
            ],
        ),
        None => (
            "Your conversations".into(),
            "Pick someone on the left, or open a space and click a member to start a \
             private conversation."
                .into(),
            Vec::new(),
        ),
    };
    egui::CentralPanel::default()
        .frame(pane(BG1))
        .show(ctx, |ui| {
            let w = ui.available_width().min(440.0);
            let top = (ui.available_height() * 0.32 - 80.0).max(24.0);
            ui.add_space(top);
            ui.vertical_centered(|ui| {
                ui.set_max_width(w);
                let (r, _) = ui.allocate_exact_size(vec2(72.0, 72.0), Sense::hover());
                let p = ui.painter();
                p.circle_filled(r.center(), 34.0, BG2);
                p.circle_filled(r.center(), 16.0, ACCENT);
                p.circle_filled(r.center(), 8.5, BG2);
                p.circle_filled(r.center(), 4.5, ACCENT_HI);
                ui.add_space(18.0);
                ui.add(egui::Label::new(RichText::new(title).font(bold(24.0)).color(TEXT)).wrap());
                ui.add_space(6.0);
                ui.add(
                    egui::Label::new(RichText::new(body).font(regular(14.5)).color(MUTED)).wrap(),
                );
                ui.add_space(22.0);
                if !buttons.is_empty() {
                    let n = buttons.len() as f32;
                    let bw = 170.0;
                    let gap = 10.0;
                    let total = n * bw + (n - 1.0) * gap;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        ui.add_space(((ui.available_width() - total) / 2.0).max(0.0));
                        for (i, (label, action)) in buttons.into_iter().enumerate() {
                            let clicked = if i == 0 {
                                primary_button(ui, label, bw, true).clicked()
                            } else {
                                ui.add(
                                    egui::Button::new(
                                        RichText::new(label).font(semibold(14.5)).color(TEXT),
                                    )
                                    .fill(BG3)
                                    .stroke(egui::Stroke::NONE)
                                    .corner_radius(CornerRadius::same(8))
                                    .min_size(vec2(bw, 40.0)),
                                )
                                .clicked()
                            };
                            if clicked {
                                actions.push(action);
                            }
                        }
                    });
                }
            });
        });
}

fn fingerprint_pretty(fp: &str) -> String {
    fp.as_bytes()
        .chunks(4)
        .map(|c| String::from_utf8_lossy(c).to_uppercase())
        .collect::<Vec<_>>()
        .chunks(8)
        .map(|row| row.join(" "))
        .collect::<Vec<_>>()
        .join("\n")
}

fn device_combo(
    ui: &mut egui::Ui,
    id: &str,
    value: &mut Option<String>,
    options: &[String],
) -> bool {
    let mut changed = false;
    let current = value.clone().unwrap_or_else(|| "System default".into());
    egui::ComboBox::from_id_salt(id)
        .width(ui.available_width())
        .selected_text(RichText::new(current).color(TEXT))
        .show_ui(ui, |ui| {
            changed |= ui.selectable_value(value, None, "System default").changed();
            for name in options {
                changed |= ui
                    .selectable_value(value, Some(name.clone()), name)
                    .changed();
            }
        });
    changed
}

fn settings(app: &mut HearthApp, ui: &mut egui::Ui, open: &mut bool) {
    ui.label(RichText::new("Settings").font(bold(24.0)).color(TEXT));
    ui.add_space(12.0);
    ui.label(RichText::new("Voice").font(semibold(14.5)).color(TEXT));
    ui.add_space(2.0);

    let (inputs, outputs) = app.devices.clone().unwrap_or_default();
    field_label(ui, "Microphone");
    let mut changed = device_combo(ui, "input", &mut app.cfg.input_device, &inputs);
    ui.add_space(4.0);
    field_label(ui, "Speakers or headphones");
    changed |= device_combo(ui, "output", &mut app.cfg.output_device, &outputs);
    if changed {
        app.cfg.save();
        if app.voice.is_some() {
            app.toast("New devices apply the next time you join voice.");
        }
    }

    ui.add_space(8.0);
    field_label(ui, "Input sensitivity");
    let mut vad = app.cfg.vad_db;
    let r = ui.add(
        egui::Slider::new(&mut vad, -70.0..=-10.0)
            .suffix(" dB")
            .fixed_decimals(0),
    );
    if r.changed() {
        app.cfg.vad_db = vad;
        app.apply_audio_settings();
    }
    if r.drag_stopped() || r.lost_focus() {
        app.cfg.save();
    }
    level_meter(app, ui);

    ui.add_space(8.0);
    field_label(ui, "Output volume");
    let mut vol = app.cfg.output_volume * 100.0;
    let r = ui.add(
        egui::Slider::new(&mut vol, 0.0..=200.0)
            .suffix(" %")
            .fixed_decimals(0),
    );
    if r.changed() {
        app.cfg.output_volume = vol / 100.0;
        app.apply_audio_settings();
    }
    if r.drag_stopped() || r.lost_focus() {
        app.cfg.save();
    }

    ui.add_space(16.0);
    ui.label(RichText::new("Keybinds").font(semibold(14.5)).color(TEXT));
    ui.add_space(2.0);
    keybind_row(app, ui, crate::hotkeys::Action::Mute, "Mute microphone");
    keybind_row(app, ui, crate::hotkeys::Action::Deafen, "Deafen");
    ui.label(
        RichText::new("Work in every app, also while you play.")
            .font(regular(12.5))
            .color(FAINT),
    );

    if cfg!(windows) {
        ui.add_space(16.0);
        ui.label(RichText::new("Desktop").font(semibold(14.5)).color(TEXT));
        ui.add_space(2.0);
        if secondary_button(ui, "Add Hearth to the desktop").clicked() {
            match crate::shortcut::add_to_desktop() {
                Ok(()) => app.toast("Hearth is on your desktop."),
                Err(e) => app.toast(format!("Could not add the shortcut: {e}")),
            }
        }
    }

    ui.add_space(16.0);
    ui.label(RichText::new("Account").font(semibold(14.5)).color(TEXT));
    ui.add_space(2.0);
    if let (Some(s), Some(c)) = (&app.sess, &app.conn) {
        ui.label(
            RichText::new(format!("Signed in as {} on {}", s.me.name, c.key))
                .font(regular(14.5))
                .color(MUTED),
        );
        field_label(ui, "Server fingerprint (SHA-256)");
        ui.label(
            RichText::new(fingerprint_pretty(&c.fingerprint))
                .font(egui::FontId::monospace(12.5))
                .color(MUTED),
        );
    }

    ui.add_space(18.0);
    ui.horizontal(|ui| {
        if primary_button(ui, "Done", 110.0, true).clicked() {
            *open = false;
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let out =
                egui::Button::new(RichText::new("Sign out").font(semibold(14.5)).color(BRICK))
                    .fill(BG2)
                    .min_size(vec2(100.0, 40.0));
            if ui.add(out).clicked() {
                *open = false;
                app.sign_out();
            }
        });
    });
}

/// One keybind: its name, the combination (click to record a new one) and a clear button.
fn keybind_row(app: &mut HearthApp, ui: &mut egui::Ui, action: crate::hotkeys::Action, name: &str) {
    use crate::hotkeys::{Action as Bound, Bind, bindable};
    let waiting = app.binding == Some(action);
    if waiting {
        // The first key with its modifiers becomes the bind; Escape cancels.
        let got = ui.input(|i| {
            i.events.iter().find_map(|e| match e {
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => Some((*key, *modifiers)),
                _ => None,
            })
        });
        if let Some((key, m)) = got {
            if key == Key::Escape {
                app.binding = None;
            } else if bindable(key) {
                let bind = Bind::new(m.ctrl, m.shift, m.alt, key);
                let other = match action {
                    Bound::Mute => &app.cfg.bind_deafen,
                    Bound::Deafen => &app.cfg.bind_mute,
                };
                if other.as_ref() == Some(&bind) {
                    app.toast(format!(
                        "{} is already used by the other keybind.",
                        bind.label()
                    ));
                } else {
                    match action {
                        Bound::Mute => app.cfg.bind_mute = Some(bind),
                        Bound::Deafen => app.cfg.bind_deafen = Some(bind),
                    }
                    app.cfg.save();
                    app.binding = None;
                }
            }
        }
    }
    let current = match action {
        Bound::Mute => app.cfg.bind_mute.clone(),
        Bound::Deafen => app.cfg.bind_deafen.clone(),
    };
    ui.horizontal(|ui| {
        ui.set_min_height(40.0);
        ui.label(RichText::new(name).font(regular(14.5)).color(TEXT));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if current.is_some() && !waiting {
                let clear =
                    egui::Button::new(RichText::new("Clear").font(semibold(13.5)).color(MUTED))
                        .fill(BG2)
                        .min_size(vec2(64.0, 34.0));
                if ui.add(clear).on_hover_text("Remove this keybind").clicked() {
                    match action {
                        Bound::Mute => app.cfg.bind_mute = None,
                        Bound::Deafen => app.cfg.bind_deafen = None,
                    }
                    app.cfg.save();
                    app.apply_binds();
                }
            }
            let (text, color) = if waiting {
                ("Press keys… (Esc cancels)".to_string(), ACCENT)
            } else {
                match &current {
                    Some(b) => (b.label(), TEXT),
                    None => ("Not set".to_string(), FAINT),
                }
            };
            let button = egui::Button::new(RichText::new(text).font(semibold(13.5)).color(color))
                .fill(BG0)
                .stroke(stroke(1.0, if waiting { ACCENT } else { BORDER }))
                .min_size(vec2(150.0, 34.0));
            if ui
                .add(button)
                .on_hover_text("Click, then press the keys for this keybind")
                .clicked()
            {
                app.binding = if waiting { None } else { Some(action) };
            }
        });
    });
}

fn level_meter(app: &HearthApp, ui: &mut egui::Ui) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 10.0), Sense::hover());
    let p = ui.painter().clone();
    p.rect_filled(r, CornerRadius::same(5), BG0);
    let to_x = |db: f32| r.left() + r.width() * ((db + 70.0) / 70.0).clamp(0.0, 1.0);
    let threshold = to_x(app.cfg.vad_db);
    match &app.voice {
        Some(v) => {
            let level = v.shared.level_db();
            let x = to_x(level);
            let color = if level > app.cfg.vad_db && !app.sess.as_ref().is_some_and(|s| s.muted) {
                GREEN
            } else {
                MUTED
            };
            p.rect_filled(
                Rect::from_min_max(r.min, pos2(x, r.bottom())),
                CornerRadius::same(5),
                color,
            );
        }
        None => {
            ui.label(
                RichText::new("Join a voice room to see your microphone level.")
                    .font(regular(12.5))
                    .color(FAINT),
            );
        }
    }
    p.vline(threshold, r.y_range().expand(3.0), stroke(2.0, ACCENT));
}

pub fn toast(app: &mut HearthApp, ctx: &egui::Context) {
    let Some((msg, at)) = &app.toast else { return };
    let left = Duration::from_secs(4).saturating_sub(at.elapsed());
    if left.is_zero() {
        app.toast = None;
        return;
    }
    let msg = msg.clone();
    egui::Area::new(Id::new("toast"))
        .anchor(Align2::CENTER_BOTTOM, vec2(0.0, -96.0))
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            Frame::new()
                .fill(BG3)
                .stroke(stroke(1.0, BORDER))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::symmetric(16, 10))
                .shadow(egui::Shadow {
                    offset: [0, 8],
                    blur: 24,
                    spread: 0,
                    color: SHADOW,
                })
                .show(ui, |ui| {
                    // An Area starts with no width, so a plain label would wrap every
                    // word onto its own line.
                    let max = (ctx.screen_rect().width() - 80.0).clamp(200.0, 560.0);
                    let galley = ui.painter().layout(msg, regular(14.5), TEXT, max);
                    ui.add(egui::Label::new(galley))
                });
        });
    ctx.request_repaint_after(left.min(Duration::from_millis(500)));
    let _ = Instant::now();
}

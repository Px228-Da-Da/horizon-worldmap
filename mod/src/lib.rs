//! World Map for Horizon Nightly 2026-12-04, on the mod API alone (no game internals, no
//! mixins), so the launcher builds it without the horizon-mixins tool.
//!
//! `map_core.rs` (the explored map, its region files and its image) and `runtime.rs` (the
//! screen, the waypoints, the minimap, the markers, `/wp`) are Px228-Da-Da's World Map 0.7.0,
//! with only their calls into the game changed. The original was spliced into the game's own
//! files with mixins and read the game's chunks and state directly; here:
//! - the terrain scan (`scan.rs`) reads each column through the API (`client_surface_heights`,
//!   the level's block states, their map colour and the light), with the minimap's map-item
//!   rules unchanged;
//! - the game calls the original made (`native_fill`, `native_mod_screen_open`, ...) are the
//!   methods of [`Game`] below, each a mod API call;
//! - the hooks: `render_frame_pre` (the scan, the keys, the image), `screen_*` (the map screen),
//!   `render_gui_post` (the minimap and the markers in the world), `command` and
//!   `register_client_commands` (`/wp`, the [Add] of a shared place), `client_chat_received`
//!   (a shared place gets its [Add]);
//! - the settings are Options > Mods > World Map (`register_setting`), the keys Options >
//!   Controls (`register_key_mapping`);
//! - the map's image (the map screen's, else the minimap's) is the mod's own dynamic texture
//!   `worldmap:view` (12-04's `create_dynamic_texture`), not the one image all mods share, so it
//!   leaves Custom Player Models' skins alone.

mod map_core;
mod log;
#[allow(dead_code)]
mod runtime;
mod scan;

use mod_api::{
    BlockState, ClientHost, DynamicTextureError, Identifier, ClientChatReceivedEvent, Command, CommandEvent, DrawContext, Flow,
    Heightmap, Hooks, KeyRegistration, LevelRef, LightLayer, Registrar, RegisterClientCommandsEvent,
    RegistrationContext, RenderFramePreEvent, RenderGuiPostEvent, ScreenCharTypedPreEvent,
    ScreenKeyPressedPreEvent, ScreenMouseButtonPressedPreEvent, ScreenMouseButtonReleasedPreEvent,
    ScreenMouseDraggedPreEvent, ScreenMouseScrolledPreEvent, ScreenRenderPostEvent, SettingSpec, Text,
    BlockFace, BlockMetadata, HostBlockStates, SupportType,
};
use mod_api::text::{TextClick, TextHover, TextStyle};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Instant;

pub use runtime::ID;

/// The sprite `mod_image` fills.
pub const MOD_IMAGE_SPRITE: &str = "worldmap:view";

// ---- The game, as the original called it --------------------------------------------------------

enum HostRef<'a> {
    Read(&'a dyn ClientHost),
    Write(&'a mut dyn ClientHost),
}

/// What the original's code calls `game`: the host of the hook that runs, with the calls the
/// original made of the game, each a mod API call. Hooks that are given only a reading host
/// (the screen's input hooks) can't open or close screens: those wait for the next frame.
pub struct Game<'a> {
    host: HostRef<'a>,
}

/// The local player, as the original read it.
pub struct Player {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub yaw: f32,
    pub dimension: String,
}

/// The camera, for the waypoints in the world.
pub struct Camera {
    pub position: [f64; 3],
}

/// What the original drew into: a draw context and its size in GUI pixels.
pub struct HudBatch<'a> {
    pub draw: &'a mut dyn DrawContext,
    pub width: f32,
    pub height: f32,
}

impl<'a> HudBatch<'a> {
    pub fn new(draw: &'a mut dyn DrawContext) -> Self {
        let [width, height] = draw.size();
        GUI.with(|g| g.set((width, height)));
        Self { draw, width, height }
    }
}

thread_local! {
    /// The GUI's size, as the last drawing hook gave it.
    static GUI: Cell<(f32, f32)> = const { Cell::new((0.0, 0.0)) };
    /// Each block state's map colour and flags (`scan.rs`): the API is asked once per state.
    static PALETTE: RefCell<HashMap<BlockState, (u8, u8)>> = RefCell::new(HashMap::new());
}

/// Screens the map asks for from hooks that can't open or close them: done in the next frame.
static WANTS: Mutex<(bool, bool)> = Mutex::new((false, false));

impl<'a> Game<'a> {
    pub fn read(host: &'a dyn ClientHost) -> Self {
        Self { host: HostRef::Read(host) }
    }

    pub fn write(host: &'a mut dyn ClientHost) -> Self {
        Self { host: HostRef::Write(host) }
    }

    pub fn h(&self) -> &dyn ClientHost {
        match &self.host {
            HostRef::Read(h) => *h,
            HostRef::Write(h) => &**h,
        }
    }

    fn hm(&mut self) -> Option<&mut dyn ClientHost> {
        match &mut self.host {
            HostRef::Read(_) => None,
            HostRef::Write(h) => Some(&mut **h),
        }
    }

    pub fn native_fill(&self, batch: &mut HudBatch<'_>, rect: [f32; 4], argb: u32) {
        batch.draw.fill(rect, argb);
    }

    pub fn native_quad(&self, batch: &mut HudBatch<'_>, points: [[f32; 2]; 4], argb: u32) {
        batch.draw.quad(points, argb);
    }

    pub fn native_sprite(&self, batch: &mut HudBatch<'_>, name: &str, src: [f32; 4], dst: [f32; 4]) -> bool {
        batch.draw.sprite(name, src, dst, None)
    }

    pub fn native_text(&self, batch: &mut HudBatch<'_>, text: &str, at: [f32; 2], rgb: u32, shadow: bool) {
        let argb = if rgb >> 24 == 0 { 0xFF00_0000 | rgb } else { rgb };
        batch.draw.text(text, at, argb, shadow);
    }

    pub fn native_text_width(&self, text: &str) -> f32 {
        self.h().text_width(&Text::literal(text)).map_or(text.chars().count() as f32 * 6.0, |w| w as f32)
    }

    pub fn native_on(&self, id: &str) -> bool {
        self.h().on(id)
    }

    /// The original asked whether this is the window's own client; the hooks here only run there.
    pub fn native_window(&self) -> bool {
        true
    }

    pub fn native_playing(&self) -> bool {
        self.h().playing()
    }

    pub fn native_mod_screen(&self) -> Option<&str> {
        self.h().mod_screen()
    }

    /// The key a mapping of the mod is bound to (`key.keyboard.m`), else its default.
    pub fn native_mod_key(&self, id: &str, name: &str, default: &str) -> String {
        self.h().mod_key(id, name).map_or_else(|| default.to_owned(), |k| k.0)
    }

    pub fn native_setting(&self, id: &str, key: &str) -> Option<String> {
        self.h().setting(id, key)
    }

    pub fn native_set_setting(&self, id: &str, key: &str, value: &str) {
        self.h().set_setting(id, key, value);
    }

    pub fn native_mod_screen_open(&mut self, id: &str) -> bool {
        match self.hm() {
            Some(h) => h.mod_screen_open(id),
            None => {
                if let Ok(mut w) = WANTS.lock() {
                    w.0 = true;
                }
                false
            }
        }
    }

    pub fn native_mod_screen_close(&mut self, id: &str) {
        match self.hm() {
            Some(h) => h.mod_screen_close(id),
            None => {
                if let Ok(mut w) = WANTS.lock() {
                    w.1 = true;
                }
            }
        }
    }

    /// The map's image, as the original put it in the shared mod image: here the mod's own
    /// dynamic texture (`worldmap:view`, a GUI sprite), so no other mod's image is touched. A
    /// new size frees it and makes it again, so the half of the atlas page it lives in never
    /// has to hold the old and the new side by side.
    pub fn native_mod_image(&mut self, w: u32, h: u32, rgba: &[u8]) -> bool {
        let Some(host) = self.hm() else {
            return false;
        };
        let Ok(id) = Identifier::from_parts("worldmap", "view") else {
            return false;
        };
        let mut held = VIEW.lock().unwrap_or_else(|e| e.into_inner());
        let done = match *held {
            Some(size) if size == (w, h) => host.update_dynamic_texture(&id, w, h, rgba),
            Some(_) => {
                let _ = host.free_dynamic_texture(&id);
                host.create_dynamic_texture(&id, w, h, rgba)
            }
            None => match host.create_dynamic_texture(&id, w, h, rgba) {
                // Still there from before a reload of the mod: take it over.
                Err(DynamicTextureError::NameTaken) => {
                    let _ = host.free_dynamic_texture(&id);
                    host.create_dynamic_texture(&id, w, h, rgba)
                }
                other => other,
            },
        };
        match done {
            Ok(()) => {
                *held = Some((w, h));
                true
            }
            Err(e) => {
                *held = None;
                log::warn(&format!("World Map: the map image ({w} x {h}) was refused: {e}"));
                false
            }
        }
    }

    /// Whether the mod's key `name` was pressed since the last frame.
    pub fn consume_click(&mut self, name: &str) -> bool {
        self.hm().is_some_and(|h| h.consume_click(ID, name))
    }

    pub fn native_send_chat(&mut self, line: &str) -> Result<(), String> {
        match self.hm() {
            Some(h) => h.send_chat(line),
            None => Err("no host to send with".to_owned()),
        }
    }

    /// A line of the map's own in this client's chat: a green tag, then the line.
    pub fn native_chat(&mut self, line: &str) {
        let mut tag = TextStyle::default();
        tag.color = Some("green".to_owned());
        let mut rest = TextStyle::default();
        rest.color = Some("white".to_owned());
        let text = Text::literal("")
            .append(Text::literal("[Map] ").with_style(tag))
            .append(Text::literal(line).with_style(rest));
        if let Some(h) = self.hm() {
            let _ = h.chat_line(text);
        }
    }

    /// The instance's `config/` folder, where the original kept the maps (`config/worldmap/`).
    pub fn native_config_dir() -> Result<PathBuf, String> {
        CONFIG.lock().ok().and_then(|c| c.clone()).ok_or_else(|| "no instance folder yet".to_owned())
    }

    pub fn native_player(&self) -> Option<Player> {
        let h = self.h();
        let player = h.local_player()?;
        let e = player.entity();
        let host: &dyn mod_api::Host = h;
        let [x, y, z] = e.position(host)?;
        let [yaw, _] = e.rotation(host).unwrap_or([0.0, 0.0]);
        Some(Player { x, y, z, yaw, dimension: h.dimension().to_owned() })
    }

    /// The player is dead (the death screen).
    pub fn native_dead(&self) -> bool {
        let h = self.h();
        let host: &dyn mod_api::Host = h;
        h.local_player()
            .and_then(|p| h.living(p.entity()))
            .and_then(|l| l.health(host))
            .is_some_and(|hp| hp <= 0.0)
    }

    pub fn level(&self) -> Option<LevelRef> {
        let h = self.h();
        h.level(h.dimension())
    }

    /// The sky light at a block, 0 to 15 (None where it isn't loaded).
    pub fn sky_light(&self, pos: [i32; 3]) -> Option<i32> {
        let host: &dyn mod_api::Host = self.h();
        self.level()?.brightness(host, LightLayer::Sky, pos)
    }

    pub fn day_time(&self) -> i64 {
        let host: &dyn mod_api::Host = self.h();
        self.level().and_then(|l| l.day_time(host)).unwrap_or(6000)
    }

    pub fn language(&self) -> String {
        self.h().client_session().client_language().unwrap_or_default()
    }

    pub fn render_distance(&self) -> i32 {
        self.h().graphics_options().render_distance
    }

    /// The GUI's size in GUI pixels, from the last drawing hook.
    pub fn gui_size(&self) -> Option<(f32, f32)> {
        let g = GUI.with(Cell::get);
        (g.0 > 0.0 && g.1 > 0.0).then_some(g)
    }

    /// Where the camera is and which way it faces, between ticks.
    pub fn camera_at(&self) -> Option<(f64, f64, f32)> {
        let c = self.h().camera()?;
        Some((c.position[0], c.position[2], c.yaw))
    }

    pub fn native_camera(&self) -> Option<Camera> {
        self.h().camera().map(|c| Camera { position: c.position })
    }

    /// A world point on the screen, in GUI pixels of a `w` x `h` GUI; None behind the camera.
    pub fn project(&self, at: [f64; 3], w: f32, h: f32) -> Option<(f32, f32)> {
        let [x, y, _] = self.h().project(at)?;
        Some(((x + 1.0) / 2.0 * w, (1.0 - y) / 2.0 * h))
    }

    /// The biome at a block, as the game names it in its language.
    pub fn biome_name_at(&self, pos: [i32; 3]) -> Option<String> {
        let host: &dyn mod_api::Host = self.h();
        let id = self.level()?.client_biome(host, pos)?;
        let key = format!("biome.{}", id.replacen(':', ".", 1));
        Some(self.h().translate(&key).unwrap_or_else(|| id.trim_start_matches("minecraft:").replace('_', " ")))
    }

    /// The server this window is connected to: (the integrated world's name, the address).
    pub fn server(&self) -> (Option<String>, Option<String>) {
        match self.h().client_session().client_server() {
            Some(s) if s.integrated_local => (s.name.or(s.save_folder), None),
            Some(s) => (None, s.address),
            None => (None, None),
        }
    }

    /// The other players the client is shown, with their places: the tab list's players among
    /// the entities round the player.
    pub fn other_players(&self, around: [f64; 3], reach: f64) -> Vec<(String, [f64; 3])> {
        let h = self.h();
        let host: &dyn mod_api::Host = h;
        let Some(level) = self.level() else {
            return Vec::new();
        };
        let Some(tab) = h.client_session().client_tab_list() else {
            return Vec::new();
        };
        // A player's entity is named as the tab list names them (its uuid is the server's).
        let names: std::collections::HashSet<String> = tab.entries.into_iter().map(|e| e.name).collect();
        let me = h.local_player().map(|p| p.entity());
        let min = [around[0] - reach, -2048.0, around[2] - reach];
        let max = [around[0] + reach, 4096.0, around[2] + reach];
        let Some(entities) = level.entities_in(host, min, max) else {
            return Vec::new();
        };
        entities
            .into_iter()
            .filter(|e| Some(*e) != me)
            .filter_map(|e| {
                let name = e.name(host).filter(|n| names.contains(n))?;
                if e.is_invisible(host).unwrap_or(false) {
                    return None;
                }
                Some((name, e.position(host)?))
            })
            .collect()
    }

    /// The world as the scan reads it.
    pub fn source(&self, born: Instant) -> Option<ApiSource<'_>> {
        let level = self.level()?;
        let host: &dyn mod_api::Host = self.h();
        let (min_y, _) = level.height(host)?;
        Some(ApiSource {
            host: self.h(),
            level,
            min_y,
            revision: born.elapsed().as_secs() / 3,
        })
    }
}

static CONFIG: Mutex<Option<PathBuf>> = Mutex::new(None);

/// The size of the map's dynamic texture, once it is made.
static VIEW: Mutex<Option<(u32, u32)>> = Mutex::new(None);

// ---- The terrain, through the API ---------------------------------------------------------------

/// The scan's view of the client's world (`scan::Source`).
pub struct ApiSource<'a> {
    host: &'a dyn ClientHost,
    level: LevelRef,
    min_y: i32,
    revision: u64,
}

/// Whether a block state holds water (or lava), from its name: water, a bubble column, the
/// underwater plants (their fluid is always water) and anything waterlogged.
fn fluid_of(name: &str) -> u8 {
    let id = name.split('[').next().unwrap_or(name);
    match id {
        "minecraft:water" | "minecraft:bubble_column" | "minecraft:seagrass" | "minecraft:tall_seagrass"
        | "minecraft:kelp" | "minecraft:kelp_plant" => 1,
        "minecraft:lava" => 2,
        _ if name.contains("waterlogged=true") => 1,
        _ => 0,
    }
}

impl ApiSource<'_> {
    fn palette(&self, state: BlockState) -> (u8, u8) {
        if let Some(known) = PALETTE.with(|p| p.borrow().get(&state).copied()) {
            return known;
        }
        let host: &dyn mod_api::Host = self.host;
        let states = host.block_states();
        let color = states.map_color(state).unwrap_or(0);
        let mut name = states.name(state.block()).map(str::to_owned).unwrap_or_default();
        if state.property(&states, "waterlogged").ok().flatten() == Some("true") {
            name.push_str("[waterlogged=true]");
        }
        let mut flags = fluid_of(&name);
        // A waterlogged block shows itself when it is sturdy on top (stairs upside down,
        // slabs on top): its top is asked of the level where it stands, once per state.
        if flags == 1 && color != scan::WATER && !name.starts_with("minecraft:water") {
            flags |= 0x10; // asked per place below
        }
        PALETTE.with(|p| p.borrow_mut().insert(state, (color, flags)));
        (color, flags)
    }
}

impl scan::Source for ApiSource<'_> {
    fn min_y(&self) -> i32 {
        self.min_y
    }

    fn loaded(&mut self, cx: i32, cz: i32) -> bool {
        let host: &dyn mod_api::Host = self.host;
        self.level.is_loaded(host, [cx * 16 + 8, self.min_y, cz * 16 + 8])
    }

    fn tops(&mut self, cx: i32, cz: i32) -> Option<[i32; 256]> {
        let columns: Vec<(i32, i32)> =
            (0..256).map(|i| (cx * 16 + (i & 15), cz * 16 + (i >> 4))).collect();
        let heights = self.host.client_surface_heights(&columns, Heightmap::WorldSurface).ok()?;
        let mut out = [self.min_y; 256];
        for (o, h) in out.iter_mut().zip(heights) {
            *o = h?;
        }
        Some(out)
    }

    fn block(&mut self, x: i32, y: i32, z: i32) -> (u8, u8) {
        let host: &dyn mod_api::Host = self.host;
        let Some(state) = self.level.block_state(host, [x, y, z]) else {
            return (0, 0);
        };
        let (color, flags) = self.palette(state);
        if flags & 0x10 == 0 {
            return (color, flags);
        }
        let sturdy = self
            .level
            .block_face_sturdy(host, [x, y, z], BlockFace::Up, SupportType::Full)
            .unwrap_or(false);
        (color, (flags & scan::FLUID) | if sturdy { scan::STURDY_TOP } else { 0 })
    }

    fn light(&mut self, x: i32, y: i32, z: i32) -> u8 {
        let host: &dyn mod_api::Host = self.host;
        self.level
            .brightness(host, LightLayer::Block, [x, y, z])
            .map_or(0, |l| l.clamp(0, 15) as u8)
    }

    fn revision(&self) -> u64 {
        self.revision
    }
}

// ---- Settings and keys --------------------------------------------------------------------------

/// The settings the original kept as switches and two choices, by the same keys.
fn specs() -> Vec<SettingSpec> {
    let label = |k: &str| format!("worldmap.setting.{k}");
    let toggle = |k: &str, default: bool| SettingSpec::toggle(k, label(k), default).tooltip(format!("{}.tooltip", label(k)));
    vec![
        toggle("minimap", true),
        SettingSpec::choice(
            "minimap_corner",
            label("minimap_corner"),
            ["top_left", "top_right", "bottom_left", "bottom_right"].iter().map(|c| format!("worldmap.corner.{c}")),
            0,
        ),
        SettingSpec::choice(
            "minimap_size",
            label("minimap_size"),
            ["small", "medium", "large"].iter().map(|c| format!("worldmap.size.{c}")),
            1,
        ),
        toggle("minimap_rotate", true),
        toggle("trail", true),
        toggle("markers", true),
        toggle("death", true),
        toggle("players", true),
        toggle("lighting", true),
    ]
}

// ---- Hooks ---------------------------------------------------------------------------------------

#[derive(Default)]
struct Mod;

#[mod_api::horizon_mod]
impl Hooks for Mod {
    fn register(&self, r: &mut dyn Registrar, cx: &RegistrationContext) {
        let _ = cx;
        for (name, _, default) in runtime::KEYS {
            r.register_key_mapping(
                KeyRegistration::new(name, default)
                    .label(&format!("worldmap.key.{name}"))
                    .category("worldmap.category"),
            );
        }
        for spec in specs() {
            if let Err(e) = r.register_setting(spec) {
                log::warn(&format!("World Map: a setting was refused: {e}"));
            }
        }
    }

    /// A setting changed on Options > Mods > World Map.
    fn setting_changed(&self, host: &mut dyn ClientHost, event: &mut mod_api::SettingChangedEvent<'_>) {
        let _ = event;
        runtime::reload_settings(&Game::write(host));
    }

    /// Each frame: the keys, the scan, the image, what waits to be done.
    fn render_frame_pre(&self, host: &mut dyn ClientHost, event: &mut RenderFramePreEvent) {
        let _ = event;
        if let Ok(mut c) = CONFIG.lock()
            && c.is_none()
        {
            *c = Some(host.instance_dir().join("config"));
        }
        let (open, close) = WANTS.lock().map(|mut w| std::mem::take(&mut *w)).unwrap_or_default();
        if close {
            host.mod_screen_close(ID);
        }
        if open && host.mod_screen().is_none() {
            host.mod_screen_open(ID);
        }
        let mut game = Game::write(host);
        runtime::keys_frame(&mut game);
        runtime::frame(&mut game);
    }

    /// The minimap and the waypoints in the world, over the HUD.
    fn render_gui_post(&self, host: &dyn ClientHost, event: &mut RenderGuiPostEvent<'_>) {
        let game = Game::read(host);
        let mut batch = HudBatch::new(&mut *event.draw);
        runtime::hud(&game, &mut batch);
    }

    fn screen_render_post(&self, host: &dyn ClientHost, event: &mut ScreenRenderPostEvent<'_>) {
        if host.mod_screen() != Some(ID) {
            return;
        }
        let game = Game::read(host);
        let screen = event.screen;
        let mut batch = HudBatch::new(&mut *event.draw);
        runtime::draw(&game, &mut batch, screen);
    }

    fn screen_mouse_button_pressed_pre(&self, host: &dyn ClientHost, event: &mut ScreenMouseButtonPressedPreEvent<'_>) -> Flow {
        let game = Game::read(host);
        let mut canceled = false;
        runtime::pressed(&game, event.screen, event.button, &mut canceled);
        flow(canceled)
    }

    fn screen_mouse_button_released_pre(&self, host: &dyn ClientHost, _event: &mut ScreenMouseButtonReleasedPreEvent<'_>) -> Flow {
        let game = Game::read(host);
        let mut canceled = false;
        runtime::released(&game, &mut canceled);
        flow(canceled)
    }

    fn screen_mouse_dragged_pre(&self, host: &dyn ClientHost, event: &mut ScreenMouseDraggedPreEvent<'_>) -> Flow {
        let game = Game::read(host);
        let mut canceled = false;
        runtime::dragged(&game, event.screen, event.button, event.delta, &mut canceled);
        flow(canceled)
    }

    fn screen_mouse_scrolled_pre(&self, host: &dyn ClientHost, event: &mut ScreenMouseScrolledPreEvent<'_>) -> Flow {
        let game = Game::read(host);
        let mut canceled = false;
        runtime::scrolled(&game, event.screen, event.scroll, &mut canceled);
        flow(canceled)
    }

    fn screen_char_typed_pre(&self, host: &dyn ClientHost, event: &mut ScreenCharTypedPreEvent<'_>) -> Flow {
        let game = Game::read(host);
        let mut canceled = false;
        runtime::typed(&game, event.c, &mut canceled);
        flow(canceled)
    }

    fn screen_key_pressed_pre(&self, host: &dyn ClientHost, event: &mut ScreenKeyPressedPreEvent<'_>) -> Flow {
        let mut game = Game::read(host);
        let mut canceled = false;
        runtime::screen_key(&mut game, event.key, &mut canceled);
        flow(canceled)
    }

    /// `/wp` in the chat box, with its words, so the box colours and completes them.
    fn register_client_commands(&self, host: &mut dyn ClientHost, event: &mut RegisterClientCommandsEvent<'_>) {
        let _ = host;
        event.commands.push(Command::new("wp"));
        for word in ["add", "del", "rename", "list", "share", "clear", "help"] {
            event.commands.push(Command::new(&format!("wp {word}")));
            event.commands.push(Command::new(&format!("wp {word} <args:text>")));
        }
    }

    /// `/wp ...`, and the [Add] of a shared place (a command of the mod's own that never goes to
    /// the server).
    fn command(&self, host: &mut dyn ClientHost, event: &mut CommandEvent<'_>) -> Flow {
        let mut game = Game::write(host);
        let mut ran = false;
        runtime::command(&mut game, event.command, &mut ran);
        flow(ran)
    }

    /// A place a player shared in the chat gets a green [Add].
    fn client_chat_received(&self, host: &mut dyn ClientHost, event: &mut ClientChatReceivedEvent<'_>) -> Flow {
        let game = Game::read(host);
        runtime::chat_received(&game, &mut *event.message);
        Flow::Continue
    }
}

fn flow(cancel: bool) -> Flow {
    if cancel { Flow::Cancel } else { Flow::Continue }
}

/// A line of chat as plain text.
pub fn plain(game: &Game<'_>, text: &Text) -> String {
    game.h().text_string(text).unwrap_or_default()
}

/// The [Add] of a shared place: green, bold, underlined, running the mod's command.
pub fn add_button(label: String, command: String, hover: String) -> Text {
    let mut style = TextStyle::default();
    style.color = Some("#55FF55".to_owned());
    style.bold = Some(true);
    style.underlined = Some(true);
    style.click = Some(TextClick::RunCommand(command));
    // Through a fn value: the Nightly fit scan reads `TextHover::Text(…)` as a literal of the
    // struct `Text`, which would keep the package off the next Nightlies.
    let hover_text: fn(Box<Text>) -> TextHover = TextHover::Text;
    style.hover = Some(hover_text(Box::new(Text::literal(hover))));
    Text::literal(label).with_style(style)
}


//! Ventana principal: estado del equipo, conexión a otro equipo, vista remota y control.

use crate::APP_NAME;
use crate::discovery::Discovery;
use crate::host::Host;
use crate::keyhook;
use crate::keymap;
use crate::plugins::{self, IGP_SOFT};
use crate::recents::{self, SavedDevice};
use crate::uac;
use crate::updater::{self, Updater};
use crate::viewer::{PluginState, RemoteCursor, Status, Viewer};
use eframe::egui::{
    self, Color32, ColorImage, CornerRadius, Event, Frame, Key, Modifiers, PointerButton, Rect,
    Pos2, RichText, Sense, Stroke, TextureHandle, TextureOptions, ThemePreference, Vec2, pos2, vec2,
};
use eframe::egui_wgpu::SurfaceConfig;
use lcv_proto::{Message, MouseButton};
use std::time::Duration;

/// Preferencia de tema de la interfaz.
#[derive(Clone, Copy, PartialEq)]
enum Theme {
    System,
    Light,
    Dark,
}

impl Theme {
    fn from_str(s: &str) -> Self {
        match s {
            "light" => Theme::Light,
            "dark" => Theme::Dark,
            _ => Theme::System,
        }
    }
    fn as_str(self) -> &'static str {
        match self {
            Theme::System => "system",
            Theme::Light => "light",
            Theme::Dark => "dark",
        }
    }
    fn preference(self) -> ThemePreference {
        match self {
            Theme::System => ThemePreference::System,
            Theme::Light => ThemePreference::Light,
            Theme::Dark => ThemePreference::Dark,
        }
    }
}

/// Canal de actualizaciones.
#[derive(Clone, Copy, PartialEq)]
enum Channel {
    Stable,
    Beta,
}

impl Channel {
    fn from_str(s: &str) -> Self {
        if s == "beta" { Channel::Beta } else { Channel::Stable }
    }
    fn as_str(self) -> &'static str {
        match self {
            Channel::Stable => "stable",
            Channel::Beta => "beta",
        }
    }
    fn is_beta(self) -> bool {
        matches!(self, Channel::Beta)
    }
}

/// Verde "conectado", gris "desconectado", naranja "ocupado", rojo "controlando".
/// Páginas de la pantalla de inicio (barra de navegación). Diseño: replica/design/components.md.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Connect,
    ThisPc,
    Plugins,
    Settings,
}

impl Page {
    const ALL: [(Page, &'static str, &'static str); 4] = [
        (Page::Connect, "🖥", "Conectar"),
        (Page::ThisPc, "🛡", "Este equipo"),
        (Page::Plugins, "🔌", "Complementos"),
        (Page::Settings, "⚙", "Ajustes"),
    ];
}

const GREEN: Color32 = Color32::from_rgb(46, 170, 90);
const ORANGE: Color32 = Color32::from_rgb(210, 150, 50);
const RED: Color32 = Color32::from_rgb(214, 78, 70);

pub fn run(host: Host, discovery: Discovery) -> anyhow::Result<()> {
    let mut options = eframe::NativeOptions::default();
    options.viewport = egui::ViewportBuilder::default()
        .with_title(APP_NAME)
        .with_inner_size([1280.0, 800.0])
        .with_min_inner_size([520.0, 360.0]);
    // Icono de la ventana (barra de tareas y Alt+Tab).
    if let Ok(icon) = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")) {
        options.viewport = options.viewport.with_icon(icon);
    }
    // VSync con un solo fotograma en cola: baja latencia de presentación sin que la ventana se
    // redibuje de forma ilimitada (eso saturaba un núcleo y frenaba la captura DXGI del host).
    options.wgpu_options.surface = SurfaceConfig {
        present_mode: eframe::wgpu::PresentMode::AutoVsync,
        desired_maximum_frame_latency: Some(1),
    };
    let result = eframe::run_native(
        APP_NAME,
        options,
        Box::new(|cc| {
            // Icono en la bandeja: cerrar la ventana deja el programa abierto y recibiendo conexiones.
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            match cc.window_handle().map(|h| h.as_raw()) {
                Ok(RawWindowHandle::Win32(h)) => {
                    let name = hostname::get().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    let ip = local_ip().unwrap_or_else(|| "sin red".into());
                    crate::tray::start(h.hwnd.get(), host.clone(), cc.egui_ctx.clone(), name, ip);
                }
                other => tracing::warn!("bandeja: no se obtuvo la ventana ({other:?}); sin icono en la bandeja"),
            }
            Ok(Box::new(App::new(host, discovery)))
        }),
    )
    .map_err(|e| anyhow::anyhow!("no se pudo abrir la ventana: {e}"));
    crate::tray::remove();
    result
}

struct App {
    host: Host,
    discovery: Discovery,
    /// Equipos recientes (se recarga del disco al conectar o al cambiar favoritos).
    recents: Vec<SavedDevice>,
    /// Evita guardar el mismo "reciente" varias veces durante una sesión.
    recorded_recent: bool,
    viewer: Option<Viewer>,
    address: String,
    /// Contraseña que el usuario escribe en el cuadro que aparece al conectar.
    prompt_password: String,
    /// Marcar "recordar contraseña" en ese cuadro.
    prompt_remember: bool,
    /// Campo para configurar la contraseña de acceso de ESTE equipo (lado controlado).
    access_password: String,
    /// ¿Hay una contraseña de acceso configurada en este equipo?
    has_access_password: bool,
    texture: Option<TextureHandle>,
    /// Miniaturas de los monitores remotos (vista previa al pasar el cursor por los botones 1 2 3…).
    previews: std::collections::HashMap<u32, TextureHandle>,
    local_name: String,
    local_ip: String,
    present_ms: f32,
    last_close_reason: Option<String>,
    uac_enabled: Option<bool>,
    updater: Updater,
    update_checked: bool,
    /// Estado de los modificadores enviado por última vez al host.
    sent_mods: Modifiers,
    /// Última posición del ratón enviada (para no repetir).
    last_mouse: Option<(u16, u16)>,
    /// Botones cuya pulsación se envió al remoto: su liberación se envía siempre, aunque el puntero
    /// ya no esté sobre la imagen (si no, el botón quedaría pulsado allí).
    remote_buttons: Vec<MouseButton>,
    /// El control remoto está activo (la vista tiene el foco).
    controlling: bool,
    /// Captura de teclado activa: todas las teclas (Windows, Alt+Tab…) van al equipo remoto.
    capture: bool,
    /// Abrir el programa al iniciar sesión en Windows (persistido).
    autostart: bool,
    /// Arrancó al iniciar sesión: la ventana se oculta en la bandeja en cuanto el icono esté puesto.
    start_in_tray: Option<std::time::Instant>,
    /// Tema de la interfaz (persistido).
    theme: Theme,
    /// Canal de actualizaciones (persistido).
    channel: Channel,
    /// El usuario ocultó el aviso de actualización (no crítica) en esta sesión.
    update_dismissed: bool,
    /// Página de la pantalla de inicio que se está viendo.
    page: Page,
    /// Permitir que quien controla este equipo abra complementos (persistido).
    plugins_allowed: bool,
    /// IGP_Soft en este equipo, releído del registro cada pocos segundos.
    igp_local: Option<plugins::Installed>,
    igp_checked: Option<std::time::Instant>,
    /// Cómo se ajusta la pantalla remota a la ventana (se recuerda por equipo).
    view: ViewMode,
    /// Equipo para el que se cargó `view`.
    view_host: String,
    /// Punto de la imagen remota (en sus píxeles) que queda en el centro de la vista.
    view_center: Option<Pos2>,
    /// Zoom efectivo del último fotograma dibujado, en % (100 = un píxel remoto por píxel tuyo).
    view_pct: f32,
    /// Formas del puntero remoto ya convertidas en texturas, por id.
    cursor_textures: std::collections::HashMap<u64, CursorTexture>,
    /// Tamaño del puntero remoto respecto al real (persistido).
    cursor_scale: f32,
}

/// Cómo se ajusta la pantalla remota a la ventana. La resolución del equipo remoto no cambia nunca.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ViewMode {
    /// Entera dentro de la ventana.
    Fit,
    /// Llena el ancho (monitores panorámicos y curvos) y se desplaza en vertical.
    FitWidth,
    /// Porcentaje fijo; 100 = tamaño real.
    Zoom(u16),
}

const ZOOM_STEPS: [u16; 13] = [25, 33, 50, 67, 75, 90, 100, 110, 125, 150, 200, 300, 400];

impl ViewMode {
    fn parse(s: &str) -> Self {
        match s {
            "width" => Self::FitWidth,
            _ => s.parse::<u16>().ok().filter(|p| ZOOM_STEPS.contains(p)).map_or(Self::Fit, Self::Zoom),
        }
    }

    fn as_str(self) -> String {
        match self {
            Self::Fit => "fit".into(),
            Self::FitWidth => "width".into(),
            Self::Zoom(p) => p.to_string(),
        }
    }

    /// Puntos de egui por píxel remoto.
    fn scale(self, area: Rect, size: Vec2, pixels_per_point: f32) -> f32 {
        match self {
            Self::Fit => (area.width() / size.x).min(area.height() / size.y),
            Self::FitWidth => area.width() / size.x,
            Self::Zoom(p) => p as f32 / 100.0 / pixels_per_point,
        }
    }
}

/// Forma del puntero remoto lista para dibujar (tamaño y punto activo en sus píxeles).
struct CursorTexture {
    tex: TextureHandle,
    size: Vec2,
    hot: Vec2,
}

impl App {
    fn new(host: Host, discovery: Discovery) -> Self {
        Self {
            host,
            discovery,
            recents: recents::load(),
            recorded_recent: false,
            viewer: None,
            address: String::new(),
            prompt_password: String::new(),
            prompt_remember: false,
            access_password: String::new(),
            has_access_password: crate::auth::has_password(),
            texture: None,
            previews: Default::default(),
            local_name: hostname::get().map(|h| h.to_string_lossy().into_owned()).unwrap_or_default(),
            local_ip: local_ip().unwrap_or_else(|| "sin red".into()),
            present_ms: 0.0,
            last_close_reason: None,
            uac_enabled: uac::is_enabled(),
            updater: Updater::new(),
            update_checked: false,
            sent_mods: Modifiers::default(),
            last_mouse: None,
            remote_buttons: Vec::new(),
            controlling: false,
            capture: true,
            theme: Theme::from_str(&crate::settings::load_theme()),
            channel: Channel::from_str(&crate::settings::load_channel()),
            update_dismissed: false,
            page: Page::Connect,
            plugins_allowed: crate::settings::load_plugins_allowed(),
            igp_local: None,
            igp_checked: None,
            view: ViewMode::Fit,
            view_host: String::new(),
            view_center: None,
            view_pct: 100.0,
            cursor_textures: Default::default(),
            cursor_scale: crate::settings::load_cursor_scale(),
            autostart: crate::settings::load_autostart(),
            start_in_tray: crate::autostart::started_in_tray().then(std::time::Instant::now),
        }
    }

    /// IGP_Soft instalado en este equipo (se relee del registro como mucho cada 3 s).
    fn igp_local(&mut self) -> Option<plugins::Installed> {
        if self.igp_checked.is_none_or(|t| t.elapsed() > Duration::from_secs(3)) {
            self.igp_local = plugins::detect(IGP_SOFT);
            self.igp_checked = Some(std::time::Instant::now());
        }
        self.igp_local.clone()
    }

    /// Busca actualizaciones según el canal. En Estable con una beta instalada, ofrece volver a la
    /// última estable aunque sea más antigua (cambio de canal "hacia atrás").
    fn check_updates(&self, ctx: &egui::Context) {
        if !self.channel.is_beta() && updater::current_version().contains('-') {
            self.updater.check_stable(ctx.clone());
        } else {
            self.updater.check(ctx.clone(), self.channel.is_beta());
        }
    }

    /// Devuelve la versión nueva encontrada (si la hay), para avisos y actualización obligatoria.
    fn found_release(&self) -> Option<updater::Release> {
        match &*self.updater.status() {
            updater::Status::Found(r) => Some(r.clone()),
            _ => None,
        }
    }

    /// Aplica el tema elegido y el acento azul, en claro u oscuro con el mismo diseño.
    fn apply_theme(&self, ctx: &egui::Context) {
        ctx.set_theme(self.theme.preference());
        // El mismo acento y redondeos en claro y oscuro (comparten diseño).
        ctx.style_mut_of(egui::Theme::Dark, |s| tune_style(s, true));
        ctx.style_mut_of(egui::Theme::Light, |s| tune_style(s, false));
    }

    fn accent(ui: &egui::Ui) -> Color32 {
        if ui.visuals().dark_mode { Color32::from_rgb(74, 144, 246) } else { Color32::from_rgb(26, 108, 224) }
    }

    /// Franja superior: solo aparece si hay un aviso (error de escucha, alguien controlándote o
    /// una actualización obligatoria pendiente mientras hay sesión).
    fn status_strip(&mut self, ui: &mut egui::Ui) {
        let (listen_error, session) = {
            let st = self.host.state();
            (st.listen_error.clone(), st.session.as_ref().map(|s| (s.name.clone(), s.peer.ip())))
        };
        let critical_in_session = self.viewer.is_some() && self.found_release().is_some_and(|r| r.critical);
        if listen_error.is_none() && session.is_none() && !critical_in_session {
            return;
        }
        egui::Panel::top("status").show(ui, |ui| {
            ui.add_space(4.0);
            if let Some(err) = &listen_error {
                ui.colored_label(RED, format!("⚠ No se pueden recibir conexiones: {err}"));
            }
            if let Some((name, ip)) = &session {
                ui.horizontal(|ui| {
                    ui.colored_label(RED, "●");
                    ui.label(format!("«{name}» ({ip}) está viendo y controlando este equipo"));
                    if ui.button("Desconectar").clicked() {
                        self.host.disconnect();
                    }
                });
            }
            if critical_in_session {
                ui.colored_label(RED, "⚠ Actualización obligatoria disponible: se aplicará al cerrar la sesión.");
            }
            ui.add_space(4.0);
        });
    }

    /// Barra de navegación: una entrada por página y, abajo, un resumen de este equipo.
    fn nav_rail(&mut self, ui: &mut egui::Ui, pal: &Palette) {
        ui.add_space(16.0);
        ui.horizontal(|ui| {
            ui.add_space(8.0);
            ui.vertical(|ui| {
                ui.label(RichText::new(APP_NAME).strong().size(22.0).color(pal.accent));
                ui.label(RichText::new(format!("v{}", updater::current_version())).small().color(pal.text_muted));
            });
        });
        ui.add_space(18.0);
        let update = self.found_release().is_some();
        for (page, icon, label) in Page::ALL {
            let badge = (page == Page::Settings && update).then_some(pal.accent);
            if nav_item(ui, icon, label, self.page == page, badge, pal).clicked() {
                self.page = page;
            }
            ui.add_space(2.0);
        }

        // Resumen de este equipo, abajo del todo (≈ 84 px de alto); lleva a su página.
        ui.add_space((ui.available_height() - 98.0).max(12.0));
        let visible = self.discovery.is_discoverable();
        let port = self.host.state().port;
        let resp = Frame::new()
            .fill(pal.card_bg)
            .stroke(Stroke::new(1.0, pal.card_border))
            .corner_radius(10)
            .inner_margin(12)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 4.0;
                ui.label(RichText::new(&self.local_name).strong().color(pal.text_strong));
                ui.label(RichText::new(format!("{}:{port}", self.local_ip)).monospace().small().color(pal.text_muted));
                let (txt, col) = if visible { ("● Visible en la red", pal.success_text) } else { ("○ Oculto en la red", pal.text_muted) };
                ui.label(RichText::new(txt).small().color(col));
            })
            .response
            .interact(Sense::click());
        if resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Abrir «Este equipo»").clicked() {
            self.page = Page::ThisPc;
        }
    }

    /// Contenido de la página elegida (con el aviso de actualización arriba, en cualquier página).
    fn page_area(&mut self, ui: &mut egui::Ui, pal: &Palette) {
        ui.set_max_width(760.0);
        self.update_banner(ui);
        ui.add_space(8.0);
        match self.page {
            Page::Connect => self.page_connect(ui, pal),
            Page::ThisPc => self.page_this_pc(ui, pal),
            Page::Plugins => self.page_plugins(ui, pal),
            Page::Settings => self.page_settings(ui, pal),
        }
    }

    fn page_connect(&mut self, ui: &mut egui::Ui, pal: &Palette) {
        page_header(ui, pal, "Conectar a un equipo", "Escribe su IP o su nombre, o elige uno de tu red o de tus recientes.");
        let mut connect = false;
        card(ui, pal, "Conectar por dirección", None, |ui| {
            ui.horizontal(|ui| {
                let edit = ui.add(
                    egui::TextEdit::singleline(&mut self.address)
                        .hint_text("IP o nombre del equipo")
                        .desired_width(300.0),
                );
                connect |= edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                if ui.add(egui::Button::new(RichText::new("Conectar").strong())).clicked() {
                    connect = true;
                }
            });
            ui.label(RichText::new("Si el equipo tiene contraseña, se te pedirá al conectar.").small().color(pal.text_muted));
            if let Some(reason) = &self.last_close_reason {
                ui.add_space(4.0);
                ui.colored_label(pal.warning_text, reason);
            }
        });
        if connect {
            let addr = self.address.clone();
            self.start_connect(addr.clone(), addr, None, ui.ctx());
        }
        ui.add_space(8.0);
        self.devices_section(ui, pal);
    }

    fn page_this_pc(&mut self, ui: &mut egui::Ui, pal: &Palette) {
        page_header(ui, pal, "Este equipo", "Cómo te encuentran los demás y quién puede controlar este equipo.");
        let port = self.host.state().port;
        card(ui, pal, "Identidad", Some("Compártela con quien vaya a conectarse a este equipo."), |ui| {
            let addr = format!("{}:{port}", self.local_ip);
            egui::Grid::new("identity").num_columns(2).spacing([16.0, 6.0]).show(ui, |ui| {
                ui.label(RichText::new("Nombre").color(pal.text_muted));
                ui.label(RichText::new(&self.local_name).strong().color(pal.text_strong));
                ui.end_row();
                ui.label(RichText::new("Dirección").color(pal.text_muted));
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&addr).monospace().color(pal.text_strong));
                    if ui.small_button("Copiar").clicked() {
                        ui.ctx().copy_text(addr.clone());
                    }
                });
                ui.end_row();
            });
            ui.add_space(6.0);
            let mut visible = self.discovery.is_discoverable();
            if ui.checkbox(&mut visible, "Visible en la red").changed() {
                self.discovery.set_discoverable(visible);
            }
            ui.label(
                RichText::new("Apareces en «En la red» de los equipos de tu misma red. Desde otras redes, se conectan con tu IP.")
                    .small()
                    .color(pal.text_muted),
            );
        });
        card(ui, pal, "Acceso por contraseña", None, |ui| self.access_password_section(ui, pal));
        card(ui, pal, "Avisos de administrador (UAC)", None, |ui| self.uac_section(ui, pal));
    }

    fn page_plugins(&mut self, ui: &mut egui::Ui, pal: &Palette) {
        page_header(ui, pal, "Complementos", &format!("Programas que {APP_NAME} conecta entre los dos equipos durante una sesión."));
        card(ui, pal, "IGP_Soft", Some("Maneja desde tu IGP_Soft las pantallas del equipo que controlas."), |ui| {
            self.plugins_section(ui, pal)
        });
        card(ui, pal, "Permisos", None, |ui| {
            if ui.checkbox(&mut self.plugins_allowed, "Permitir que me controlen con complementos").changed() {
                crate::settings::save_plugins_allowed(self.plugins_allowed);
            }
            ui.label(
                RichText::new(
                    "Quien te controla puede abrir IGP_Soft y manejar desde su equipo las pantallas de este. \
                     Mientras tanto, tu IGP_Soft queda bloqueado con un aviso.",
                )
                .small()
                .color(pal.text_muted),
            );
        });
    }

    fn page_settings(&mut self, ui: &mut egui::Ui, pal: &Palette) {
        page_header(ui, pal, "Ajustes", &format!("Preferencias de {APP_NAME} en este equipo."));
        card(ui, pal, "Apariencia", None, |ui| {
            ui.horizontal(|ui| {
                setting_label(ui, pal, "Tema");
                ui.add_space(8.0);
                for (label, t) in [("Sistema", Theme::System), ("Claro", Theme::Light), ("Oscuro", Theme::Dark)] {
                    if ui.selectable_label(self.theme == t, label).clicked() {
                        self.theme = t;
                        crate::settings::save_theme(t.as_str());
                    }
                }
            });
        });
        card(ui, pal, "Inicio", None, |ui| {
            if ui.checkbox(&mut self.autostart, format!("Abrir {APP_NAME} al iniciar Windows")).changed() {
                crate::settings::save_autostart(self.autostart);
                // Las compilaciones de desarrollo no tocan el registro (ver autostart::sync).
                if !cfg!(debug_assertions)
                    && let Err(e) = crate::autostart::set(self.autostart)
                {
                    tracing::warn!("arranque con Windows: {e}");
                }
            }
            ui.label(
                RichText::new(
                    "Se abre en la bandeja al iniciar sesión y queda listo para recibir conexiones.                      Si el equipo se queda en la pantalla de bloqueo, hay que iniciar sesión primero.",
                )
                .small()
                .color(pal.text_muted),
            );
            if !cfg!(debug_assertions) && self.autostart != crate::autostart::is_registered() {
                ui.label(RichText::new("Windows no aceptó el cambio. Detalles en el registro del programa.").small().color(pal.warning_text));
            }
        });
        card(ui, pal, "Actualizaciones", None, |ui| {
            ui.label(RichText::new(format!("Versión instalada: {}", updater::current_version())).color(pal.text_strong));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                setting_label(ui, pal, "Canal");
                ui.add_space(8.0);
                for (label, c) in [("Estable", Channel::Stable), ("Beta", Channel::Beta)] {
                    if ui.selectable_label(self.channel == c, label).clicked() && self.channel != c {
                        self.channel = c;
                        crate::settings::save_channel(c.as_str());
                        self.update_dismissed = false;
                        self.check_updates(ui.ctx());
                    }
                }
            });
            if self.channel.is_beta() {
                ui.label(
                    RichText::new("Recibes versiones de prueba antes que el resto. Pueden ser inestables.")
                        .small()
                        .color(pal.warning_text),
                );
            }
            ui.add_space(8.0);
            self.updates_section(ui, pal);
        });
    }

    /// Solicitud de conexión entrante: aviso modal encima de todo (la ventana ya salió al frente).
    fn consent_dialog(&mut self, ctx: &egui::Context) {
        let Some((name, ip, since)) = self.host.state().pending.as_ref().map(|r| (r.name.clone(), r.ip, r.since)) else {
            return;
        };
        let pal = Palette::of(ctx.global_style().visuals.dark_mode);
        let left = crate::host::CONSENT_TIMEOUT.saturating_sub(since.elapsed()).as_secs();
        let mut answer = None;
        egui::Modal::new(egui::Id::unique("consent")).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.label(RichText::new("Solicitud de conexión").strong().size(15.0).color(pal.text_strong));
            ui.add_space(6.0);
            ui.label(RichText::new(format!("«{name}» ({ip}) quiere ver y controlar este equipo.")).color(pal.text_strong));
            ui.add_space(4.0);
            ui.label(RichText::new(format!("Si no respondes, se rechazará en {left} s.")).small().color(pal.text_muted));
            ui.label(RichText::new("La conexión todavía no está cifrada.").small().color(pal.warning_text));
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                let accept = egui::Button::new(RichText::new("Aceptar").strong().color(pal.on_accent)).fill(pal.accent);
                if ui.add(accept).clicked() {
                    answer = Some(true);
                }
                if ui.button("Rechazar").clicked() {
                    answer = Some(false);
                }
            });
        });
        if let Some(a) = answer {
            self.host.answer(a);
        }
        ctx.request_repaint_after(Duration::from_millis(250));
    }

    /// Aviso discreto (no crítico) de actualización disponible, en la parte superior.
    fn update_banner(&mut self, ui: &mut egui::Ui) {
        if self.update_dismissed {
            return;
        }
        let Some(r) = self.found_release() else { return };
        if r.critical {
            return; // la crítica usa la pantalla obligatoria
        }
        let accent = Self::accent(ui);
        let tint = accent.gamma_multiply(if ui.visuals().dark_mode { 0.22 } else { 0.12 });
        ui.add_space(10.0);
        Frame::group(ui.style()).fill(tint).stroke(Stroke::new(1.0, accent)).corner_radius(10).inner_margin(10).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.colored_label(accent, "●");
                let text = if r.downgrade {
                    format!("Volver a la versión estable: {}", r.version)
                } else {
                    format!("Actualización disponible: {}", r.version)
                };
                ui.label(RichText::new(text).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Ahora no").clicked() {
                        self.update_dismissed = true;
                    }
                    if ui.button(RichText::new("Instalar").strong()).clicked() {
                        self.updater.install(r.clone(), ui.ctx().clone());
                    }
                });
            });
        });
    }

    /// Pantalla a pantalla completa para una actualización crítica: solo se puede actualizar o salir.
    fn mandatory_update(&mut self, ui: &mut egui::Ui, r: updater::Release) {
        use updater::Status;
        // Instantánea del estado para no mantener bloqueado el mutex mientras se dibuja.
        let phase = match &*self.updater.status() {
            Status::Downloading(p) => Status::Downloading(*p),
            Status::Installing => Status::Installing,
            Status::Error(e) => Status::Error(e.clone()),
            _ => Status::Idle,
        };
        ui.add_space(48.0);
        ui.vertical_centered(|ui| {
            ui.label(RichText::new("⚠ Actualización obligatoria").size(26.0).strong().color(RED));
            ui.add_space(8.0);
            ui.label(format!("Esta versión incluye un cambio crítico. Debes actualizar para seguir usando {APP_NAME}."));
            ui.add_space(6.0);
            ui.label(RichText::new(format!("Nueva versión: {}", r.version)).strong());
            if !r.notes.is_empty() {
                ui.add_space(4.0);
                ui.label(RichText::new(truncate(&r.notes, 300)).small().color(Color32::GRAY));
            }
            ui.add_space(18.0);
            match phase {
                Status::Downloading(pct) => {
                    ui.add(egui::ProgressBar::new(pct as f32 / 100.0).show_percentage().desired_width(280.0));
                    ui.label(RichText::new("Descargando y verificando…").small().color(Color32::GRAY));
                }
                Status::Installing => {
                    ui.spinner();
                    ui.label(format!("Instalando… {APP_NAME} se cerrará para aplicar la actualización."));
                }
                _ => {
                    if let Status::Error(e) = &phase {
                        ui.colored_label(RED, format!("No se pudo actualizar: {e}"));
                        ui.add_space(6.0);
                    }
                    ui.horizontal(|ui| {
                        if ui.button(RichText::new("Descargar e instalar").strong()).clicked() {
                            self.updater.install(r.clone(), ui.ctx().clone());
                        }
                        if ui.button("Salir").clicked() {
                            crate::tray::quit(ui.ctx());
                        }
                    });
                }
            }
        });
    }

    /// Inicia una conexión a un equipo. Si hay contraseña guardada para ese `id`, entra automáticamente;
    /// si no y el equipo la pide, el visor la solicitará por pantalla.
    fn start_connect(&mut self, addr: String, name: String, id: Option<String>, ctx: &egui::Context) {
        if addr.trim().is_empty() {
            return;
        }
        self.texture = None;
        self.previews.clear();
        self.cursor_textures.clear();
        self.view_host.clear();
        self.view_center = None;
        self.last_close_reason = None;
        self.controlling = false;
        self.recorded_recent = false;
        self.prompt_password.clear();
        self.prompt_remember = false;
        let initial = id.as_deref().and_then(crate::auth::recall_password);
        let display = if name.trim().is_empty() { addr.trim().to_string() } else { name };
        self.viewer = Some(Viewer::connect(addr.trim().to_string(), display, initial, ctx.clone()));
    }

    /// Tarjetas de equipos encontrados en la red y de equipos recientes.
    fn devices_section(&mut self, ui: &mut egui::Ui, pal: &Palette) {
        let found = self.discovery.list();

        section_header(ui, "En la red", pal);
        ui.add_space(6.0);
        if found.is_empty() {
            ui.label(RichText::new(format!("Buscando equipos con {APP_NAME} en tu red…")).small().color(pal.text_muted));
        } else {
            let mut connect = None;
            ui.horizontal_wrapped(|ui| {
                for f in &found {
                    let act = device_card(ui, pal, &f.name, &f.addr, true, f.busy, None);
                    if act.connect {
                        connect = Some((f.addr.clone(), f.name.clone(), Some(f.id.clone())));
                    }
                }
            });
            if let Some((a, n, id)) = connect {
                self.start_connect(a, n, id, ui.ctx());
            }
        }

        ui.add_space(18.0);
        section_header(ui, "Recientes", pal);
        ui.add_space(6.0);
        if self.recents.is_empty() {
            ui.label(RichText::new("Aún no te has conectado a ningún equipo.").small().color(pal.text_muted));
            return;
        }
        let online: std::collections::HashSet<&str> = found.iter().map(|f| f.id.as_str()).collect();
        let (mut connect, mut remove_id, mut fav_toggle) = (None, None, None);
        ui.horizontal_wrapped(|ui| {
            for d in &self.recents {
                let on = online.contains(d.id.as_str());
                let act = device_card(ui, pal, &d.name, &d.addr, on, false, Some(d.favorite));
                if act.connect {
                    connect = Some((d.addr.clone(), d.name.clone(), Some(d.id.clone())));
                }
                if act.favorite {
                    fav_toggle = Some((d.id.clone(), !d.favorite));
                }
                if act.remove {
                    remove_id = Some(d.id.clone());
                }
            }
        });
        if let Some((id, fav)) = fav_toggle {
            recents::set_favorite(&id, fav);
            self.recents = recents::load();
        }
        if let Some(id) = remove_id {
            crate::auth::forget_password(&id);
            recents::remove(&id);
            self.recents = recents::load();
        }
        if let Some((a, n, id)) = connect {
            self.start_connect(a, n, id, ui.ctx());
        }
    }

    /// Configura la contraseña de acceso de ESTE equipo (lado controlado). Con contraseña, quien la
    /// sepa entra sin que haya que aceptar manualmente; sin ella (o si falla) se pide aceptación.
    fn access_password_section(&mut self, ui: &mut egui::Ui, pal: &Palette) {
        if self.has_access_password {
            ui.horizontal(|ui| {
                ui.colored_label(pal.success_text, "● Hay una contraseña configurada.");
                if ui.button("Quitar contraseña").clicked() {
                    crate::auth::clear_password();
                    self.has_access_password = crate::auth::has_password();
                    self.access_password.clear();
                }
            });
            ui.label(
                RichText::new(
                    "Quien conozca la contraseña podrá conectarse sin que tengas que aceptar. \
                     Si no la introduce o es incorrecta, aún aparecerá la ventana para aceptar.",
                )
                .small()
                .color(pal.text_muted),
            );
        } else {
            ui.label(
                RichText::new(
                    "Sin contraseña, cada conexión te pide aceptar manualmente. Define una para \
                     permitir el acceso sin confirmación en este equipo.",
                )
                .small()
                .color(pal.text_muted),
            );
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.access_password)
                        .password(true)
                        .hint_text("nueva contraseña")
                        .desired_width(180.0),
                );
                let can_save = !self.access_password.trim().is_empty();
                if ui.add_enabled(can_save, egui::Button::new("Guardar")).clicked() {
                    if crate::auth::save_password(&self.access_password) {
                        self.access_password.clear();
                        self.has_access_password = crate::auth::has_password();
                    }
                }
            });
        }
    }

    fn updates_section(&mut self, ui: &mut egui::Ui, pal: &Palette) {
        use updater::Status;
        let busy = matches!(&*self.updater.status(), Status::Checking | Status::Downloading(_) | Status::Installing);
        ui.horizontal_wrapped(|ui| {
            if ui.add_enabled(!busy, egui::Button::new("Buscar actualizaciones")).clicked() {
                self.check_updates(ui.ctx());
            }
            // El botón de instalar solo aparece si hay una versión encontrada.
            let found = match &*self.updater.status() {
                Status::Found(r) => Some(r.downgrade),
                _ => None,
            };
            let label = if found == Some(true) { "Volver a la estable" } else { "Descargar e instalar" };
            if found.is_some() && ui.button(label).clicked() {
                if let Status::Found(r) = &*self.updater.status() {
                    let release = r.clone();
                    self.updater.install(release, ui.ctx().clone());
                }
            }
        });
        ui.add_space(4.0);
        match &*self.updater.status() {
            Status::Idle => {}
            Status::Checking => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Buscando…");
                });
            }
            Status::UpToDate => {
                ui.colored_label(pal.success_text, "Estás en la última versión.");
            }
            Status::Found(r) if r.downgrade => {
                ui.colored_label(
                    pal.accent,
                    format!("Versión estable disponible: {} (se desinstala la beta y se instala la estable)", r.version),
                );
            }
            Status::Found(r) => {
                ui.colored_label(pal.accent, format!("Hay una versión nueva: {}", r.version));
                if !r.notes.is_empty() {
                    ui.label(RichText::new(truncate(&r.notes, 300)).small().color(pal.text_muted));
                }
                if !r.page.is_empty() {
                    ui.hyperlink_to("Ver notas en GitHub", &r.page);
                }
            }
            Status::Downloading(pct) => {
                ui.add(egui::ProgressBar::new(*pct as f32 / 100.0).show_percentage());
                ui.label(RichText::new("Descargando y verificando…").small().color(pal.text_muted));
            }
            Status::Installing => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(format!("Instalando… {APP_NAME} se cerrará y volverá a abrirse tras actualizar."));
                });
            }
            Status::Error(e) => {
                ui.colored_label(pal.danger_text, format!("No se pudo actualizar: {e}"));
            }
        }
    }

    /// Ajustes → Complementos: qué hay instalado aquí y si se permite usarlos desde otro equipo.
    fn plugins_section(&mut self, ui: &mut egui::Ui, pal: &Palette) {
        match self.igp_local() {
            Some(igp) => {
                ui.label(format!("IGP_Soft {}", igp.version));
                ui.label(RichText::new(igp.exe.display().to_string()).small().color(pal.text_muted));
            }
            None => {
                ui.label(RichText::new("IGP_Soft no está instalado en este equipo.").color(pal.text_muted));
                ui.hyperlink_to("Descargar IGP_Soft", plugins::IGP_SOFT_DOWNLOAD);
            }
        }
    }

    fn uac_section(&mut self, ui: &mut egui::Ui, pal: &Palette) {
        match self.uac_enabled {
            None => {
                ui.colored_label(pal.text_muted, "No se pudo leer el estado (permisos insuficientes).");
            }
            Some(state) => {
                let mut on = state;
                let resp = ui.checkbox(
                    &mut on,
                    "Mostrar los avisos de UAC en el escritorio normal (para poder aceptarlos en remoto)",
                );
                ui.label(
                    RichText::new(
                        "Al activarlo, los permisos de administrador dejan de atenuar la pantalla y se pueden \
                         controlar en remoto. Reduce una protección de Windows; desactívalo cuando no lo \
                         necesites. No afecta a la pantalla de bloqueo. Pedirá confirmación de administrador.",
                    )
                    .small()
                    .color(pal.warning_text),
                );
                if resp.changed() {
                    if uac::set(on) {
                        // Releer el valor real tras la elevación (el usuario pudo cancelar).
                        self.uac_enabled = uac::is_enabled();
                    } else {
                        self.uac_enabled = uac::is_enabled();
                    }
                }
            }
        }
    }

    fn remote(&mut self, ui: &mut egui::Ui) {
        let Some(viewer) = self.viewer.as_ref() else { return };
        let target = viewer.target.clone();
        let name = viewer.display_name.clone();
        let (status_text, stats, frame, closed, need_password, displays, current, host_id, host_name) = {
            let mut sh = viewer.shared();
            let text = match &sh.status {
                Status::Connecting => Some(format!("Conectando con {}…", viewer.target)),
                Status::NeedPassword => None,
                Status::WaitingAcceptance => Some("Esperando a que el otro usuario acepte…".to_string()),
                Status::Streaming => None,
                Status::Closed(r) => Some(r.clone()),
            };
            let closed = matches!(sh.status, Status::Closed(_));
            let need_password = matches!(sh.status, Status::NeedPassword);
            (text, sh.stats, sh.frame.take(), closed, need_password, sh.displays.clone(), sh.current_display, sh.host_id.clone(), sh.host_name.clone())
        };
        let (cursor_supported, cursor, shapes) = {
            let mut sh = viewer.shared();
            (sh.cursor_supported, sh.cursor, std::mem::take(&mut sh.cursor_shapes))
        };

        if closed {
            self.last_close_reason = status_text;
            self.viewer = None;
            self.controlling = false;
            self.remote_buttons.clear();
            keyhook::set_grab(false);
            return;
        }

        if need_password {
            self.password_prompt(ui, &name);
            return;
        }

        // Al confirmarse la sesión, guardar (una vez) el equipo en "Recientes".
        if status_text.is_none() && !self.recorded_recent && !host_id.is_empty() {
            recents::record(&host_id, &host_name, &target);
            self.recents = recents::load();
            self.recorded_recent = true;
        }
        // Vista recordada para este equipo (p. ej. un 4K siempre a tamaño real).
        if !host_id.is_empty() && self.view_host != host_id {
            self.view = ViewMode::parse(&crate::settings::load_view(&host_id));
            self.view_host = host_id.clone();
            self.view_center = None;
        }
        // Formas de puntero recién llegadas → texturas.
        for c in shapes {
            let image = ColorImage::from_rgba_unmultiplied([c.width as usize, c.height as usize], &c.rgba);
            let tex = ui.ctx().load_texture(format!("cursor-{}", c.id), image, TextureOptions::LINEAR);
            let size = vec2(c.width as f32, c.height as f32);
            self.cursor_textures.insert(c.id, CursorTexture { tex, size, hot: vec2(c.hot_x as f32, c.hot_y as f32) });
        }

        if let Some(f) = frame {
            let image = ColorImage::from_rgba_unmultiplied([f.width as usize, f.height as usize], &f.pixels);
            match &mut self.texture {
                Some(t) => t.set(image, TextureOptions::LINEAR),
                None => self.texture = Some(ui.ctx().load_texture("remote", image, TextureOptions::LINEAR)),
            }
            self.present_ms = f.received.elapsed().as_secs_f32() * 1000.0;
        }
        // Miniaturas de monitores recién llegadas → texturas.
        let fresh = self.viewer.as_ref().map(|v| std::mem::take(&mut v.shared().previews)).unwrap_or_default();
        for p in fresh {
            let image = ColorImage::from_rgba_unmultiplied([p.width as usize, p.height as usize], &p.rgba);
            match self.previews.get_mut(&p.index) {
                Some(t) => t.set(image, TextureOptions::LINEAR),
                None => {
                    let t = ui.ctx().load_texture(format!("preview-{}", p.index), image, TextureOptions::LINEAR);
                    self.previews.insert(p.index, t);
                }
            }
        }

        let igp_local = self.igp_local();
        let mut toggle_capture = false;
        let (mut new_view, mut new_cursor_scale) = (None, None);
        ui.horizontal(|ui| {
            let viewer = self.viewer.as_ref().unwrap();
            // Antes de que acepten (conectando / esperando) sirve para cancelar el intento.
            let label = if status_text.is_some() { "Cancelar" } else { "Desconectar" };
            if ui.button(label).clicked() {
                viewer.disconnect();
            }
            // Captura de teclado: cuando está activa, la tecla Windows, Alt+Tab, etc. van al remoto.
            if status_text.is_none() {
                ui.separator();
                let (txt, col) = if self.capture {
                    ("⌨ Teclado capturado", GREEN)
                } else {
                    ("⌨ Capturar teclado", Color32::GRAY)
                };
                if ui.button(RichText::new(txt).color(col)).on_hover_text("Soltar/recuperar con Ctrl+Alt+Inicio").clicked() {
                    toggle_capture = true;
                }
                // Sin hook operativo, Win/Alt+Tab no se pueden capturar: avisar en vez de fallar callado.
                match keyhook::health() {
                    keyhook::Health::Installed | keyhook::Health::Starting => {}
                    keyhook::Health::Lost => {
                        ui.colored_label(ORANGE, "⚠ Recuperando el hook de teclado…");
                    }
                    keyhook::Health::Failed => {
                        ui.colored_label(ORANGE, "⚠ Sin hook de teclado: Win y Alt+Tab no se envían")
                            .on_hover_text(format!("Windows rechazó el hook de teclado. Detalles en %LOCALAPPDATA%\\{APP_NAME}\\igpdesk.log"));
                    }
                }
                // Copia aquí del sonido del equipo remoto (solo si su versión lo envía). No silencia el
                // equipo remoto: allí sigue sonando por sus altavoces.
                if viewer.shared().audio_supported {
                    let on = viewer.audio_on();
                    let (txt, col) = if on { ("🔊 Oyendo aquí", GREEN) } else { ("🔇 Sonido en el remoto", Color32::GRAY) };
                    let hint = if on {
                        "El sonido del equipo remoto también se reproduce en este equipo. Clic para dejar de oírlo aquí                          (en el equipo remoto sigue sonando)."
                    } else {
                        "El sonido se oye en los altavoces del equipo remoto. Clic para oírlo también en este equipo."
                    };
                    if ui.button(RichText::new(txt).color(col)).on_hover_text(hint).clicked() {
                        viewer.set_audio(!on);
                    }
                }
                // Portapapeles compartido (texto e imágenes) en los dos sentidos.
                if viewer.shared().clipboard_supported {
                    let on = viewer.clipboard_on();
                    let (txt, col) = if on { ("📋 Portapapeles", GREEN) } else { ("📋 Portapapeles apagado", Color32::GRAY) };
                    let hint = if on {
                        "Lo que copias en un equipo se puede pegar en el otro (texto e imágenes). Clic para dejar de \
                         compartirlo, por ejemplo antes de copiar una contraseña: la conexión aún no está cifrada."
                    } else {
                        "El portapapeles no se comparte. Clic para poder copiar en un equipo y pegar en el otro."
                    };
                    if ui.button(RichText::new(txt).color(col)).on_hover_text(hint).clicked() {
                        viewer.set_clipboard(!on);
                    }
                }
                plugins_button(ui, viewer, igp_local.as_ref());
                view_menu(ui, self.view, self.view_pct, self.cursor_scale, cursor_supported, &mut new_view, &mut new_cursor_scale);
            }
            // Monitores del equipo remoto como botones 1 2 3… con vista previa al pasar el cursor
            // (solo si tiene más de uno). Especificación: replica/design/components.md.
            if displays.len() > 1 {
                ui.separator();
                let pal = Palette::of(ui.visuals().dark_mode);
                let supported = viewer.shared().audio_supported;
                ui.scope(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    for d in &displays {
                        let active = d.index == current;
                        let resp = monitor_chip(ui, d, active, &pal);
                        if resp.clicked() && !active {
                            viewer.select_display(d.index);
                        }
                        if resp.hovered() && !active {
                            viewer.request_preview(d.index);
                            // Mientras el cursor siga ahí, la miniatura se refresca sola.
                            ui.ctx().request_repaint_after(Duration::from_millis(250));
                        }
                        let tex = if active { self.texture.as_ref() } else { self.previews.get(&d.index) };
                        resp.on_hover_ui(|ui| monitor_preview(ui, d, tex, supported || active, &pal));
                    }
                });
            }
            ui.separator();
            match &status_text {
                Some(t) => {
                    ui.label(t);
                }
                None => {
                    ui.monospace(format!(
                        "{}x{} {:.0}fps {:.1}Mbps | red {:.1}ms host {:.1}ms decod {:.1}ms pres {:.1}ms",
                        stats.width, stats.height, stats.fps, stats.mbps, stats.rtt_ms, stats.host_ms, stats.decode_ms, self.present_ms
                    ));
                }
            };
        });
        if let Some(v) = new_view {
            self.view = v;
            if !self.view_host.is_empty() {
                crate::settings::save_view(&self.view_host, &v.as_str());
            }
        }
        if let Some(k) = new_cursor_scale {
            self.cursor_scale = k;
            crate::settings::save_cursor_scale(k);
        }
        if toggle_capture {
            self.capture = !self.capture;
            if !self.capture {
                if let Some(v) = self.viewer.as_ref() {
                    v.send(&Message::ReleaseAll);
                }
                self.sent_mods = Modifiers::default();
            }
        }
        if status_text.is_none() {
            let msg = if self.capture {
                "Teclado capturado: la tecla Windows, Alt+Tab, etc. van al equipo remoto. \
                 Pulsa Ctrl+Alt+Inicio para soltar el teclado y volver a tu equipo."
            } else {
                "Teclado NO capturado: tus teclas actúan en tu equipo. Pulsa «Capturar teclado» \
                 (o Ctrl+Alt+Inicio) para enviarlas al remoto. El ratón sigue controlando al pasar por la imagen."
            };
            ui.label(RichText::new(msg).small().color(if self.capture { GREEN } else { ORANGE }));
        }

        let area = ui.available_rect_before_wrap();
        let response = ui.allocate_rect(area, Sense::click_and_drag());
        let painter = ui.painter_at(area);
        painter.rect_filled(area, 0.0, Color32::BLACK);
        let ppp = ui.ctx().pixels_per_point();
        let hover = ui.input(|i| i.pointer.hover_pos()).filter(|_| response.contains_pointer());
        let dt = ui.input(|i| i.stable_dt).min(0.05);
        let mut image = None;
        if let Some((tex_id, size)) = self.texture.as_ref().map(|t| (t.id(), t.size_vec2())) {
            let scale = self.view.scale(area, size, ppp);
            self.view_pct = scale * ppp * 100.0;
            let (rect, panning) = self.place_image(area, size, scale, ppp, hover, cursor, dt);
            painter.image(tex_id, rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            scroll_indicators(&painter, area, rect);
            if panning {
                ui.ctx().request_repaint();
            }
            image = Some((rect, scale));
        }
        let image_rect = image.map(|(rect, _)| rect);

        // Puntero remoto encima de la imagen, siempre a su tamaño real (por reducida que se vea la
        // pantalla). Sobre la imagen sigue a tu ratón sin retraso y oculta el de Windows; fuera de
        // ella se dibuja donde está en el equipo remoto.
        if let (Some((rect, scale)), Some(rc)) = (image, cursor.filter(|_| cursor_supported && status_text.is_none()))
            && let Some(ct) = self.cursor_textures.get(&rc.id)
        {
            let over = hover.filter(|p| rect.contains(*p));
            if over.is_some() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::None);
            }
            let at = match over {
                Some(p) => rc.visible.then_some(p),
                None => rc.visible.then(|| rect.min + vec2(rc.x as f32, rc.y as f32) * scale),
            };
            if let Some(at) = at {
                let k = self.cursor_scale / ppp;
                let min = at - ct.hot * k;
                let min = pos2((min.x * ppp).round() / ppp, (min.y * ppp).round() / ppp);
                let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                painter.image(ct.tex.id(), Rect::from_min_size(min, ct.size * k), uv, Color32::WHITE);
            }
        }
        if status_text.is_none() {
            self.handle_control(ui, &response, image_rect);
        } else {
            keyhook::set_grab(false);
        }
    }

    /// Coloca la imagen remota (de `size` píxeles a `scale` puntos por píxel) en `area`. Si no cabe,
    /// acercar el ratón a un borde desplaza la vista; sin el ratón encima, la vista sigue al puntero
    /// remoto cuando sale de ella. Devuelve el rectángulo de la imagen y si se está desplazando.
    #[allow(clippy::too_many_arguments)]
    fn place_image(
        &mut self,
        area: Rect,
        size: Vec2,
        scale: f32,
        ppp: f32,
        hover: Option<Pos2>,
        cursor: Option<RemoteCursor>,
        dt: f32,
    ) -> (Rect, bool) {
        /// Franja junto a cada borde que desplaza la vista, y velocidad máxima (puntos por segundo).
        const EDGE: f32 = 56.0;
        const SPEED: f32 = 1800.0;
        let shown = size * scale;
        let overflow = vec2(
            if shown.x > area.width() + 0.5 { 1.0 } else { 0.0 },
            if shown.y > area.height() + 0.5 { 1.0 } else { 0.0 },
        );
        let mut c = self.view_center.unwrap_or(pos2(size.x / 2.0, size.y / 2.0));
        let half = area.size() / scale / 2.0;
        let mut panning = false;
        match hover {
            Some(p) => {
                let push = |pos: f32, min: f32, max: f32| {
                    if pos < min + EDGE {
                        -(1.0 - (pos - min) / EDGE)
                    } else if pos > max - EDGE {
                        1.0 - (max - pos) / EDGE
                    } else {
                        0.0
                    }
                };
                let d = vec2(push(p.x, area.min.x, area.max.x), push(p.y, area.min.y, area.max.y)) * overflow;
                if d != Vec2::ZERO {
                    let before = clamp_center(c, half, size);
                    c = clamp_center(before + d * SPEED * dt / scale, half, size);
                    panning = c != before;
                }
            }
            None => {
                if let Some(rc) = cursor.filter(|r| r.visible) {
                    let p = pos2(rc.x as f32, rc.y as f32);
                    if overflow.x > 0.0 && (p.x < c.x - half.x || p.x > c.x + half.x) {
                        c.x = p.x;
                    }
                    if overflow.y > 0.0 && (p.y < c.y - half.y || p.y > c.y + half.y) {
                        c.y = p.y;
                    }
                }
            }
        }
        let c = clamp_center(c, half, size);
        self.view_center = Some(c);
        let min = area.center() - c.to_vec2() * scale;
        // Alineada a píxeles físicos: a tamaño real se ve nítida, sin medio píxel de desenfoque.
        let min = pos2((min.x * ppp).round() / ppp, (min.y * ppp).round() / ppp);
        (Rect::from_min_size(min, shown), panning)
    }

    /// Cuadro para introducir la contraseña del equipo al que te conectas (aparece cada vez, salvo
    /// que esté guardada). Marcar "Recordar" la guarda para entrar automáticamente la próxima vez.
    fn password_prompt(&mut self, ui: &mut egui::Ui, name: &str) {
        ui.add_space(48.0);
        ui.vertical_centered(|ui| {
            ui.label(RichText::new("🔒 Contraseña requerida").size(22.0).strong());
            ui.add_space(6.0);
            ui.label(format!("El equipo «{name}» pide contraseña para conectar."));
            ui.add_space(10.0);
            let resp = ui.add(
                egui::TextEdit::singleline(&mut self.prompt_password)
                    .password(true)
                    .hint_text("contraseña")
                    .desired_width(240.0),
            );
            resp.request_focus();
            let submit = resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            ui.add_space(6.0);
            ui.checkbox(&mut self.prompt_remember, "Recordar contraseña (entrar automáticamente)");
            ui.add_space(10.0);
            let (mut go, mut cancel) = (false, false);
            ui.horizontal(|ui| {
                go = ui.button(RichText::new("Conectar").strong()).clicked();
                cancel = ui.button("Cancelar").clicked();
            });
            if go || submit {
                if let Some(v) = self.viewer.as_ref() {
                    v.provide_password(self.prompt_password.clone(), self.prompt_remember);
                }
                self.prompt_password.clear();
            }
            if cancel {
                if let Some(v) = self.viewer.as_ref() {
                    v.cancel_password();
                }
            }
        });
    }

    /// Reenvía ratón y teclado al host. El teclado se captura en "modo captura" (todas las teclas,
    /// incluida Windows/Alt+Tab, van al remoto); el hook solo suprime cuando la ventana es nuestra.
    /// El ratón se reenvía siempre que el puntero esté sobre la imagen. Ctrl+Alt+Inicio suelta.
    fn handle_control(&mut self, ui: &egui::Ui, response: &egui::Response, image_rect: Option<Rect>) {
        // El ratón solo va al remoto si el puntero está sobre la imagen y no sobre algo encima de
        // ella (el menú de complementos, la vista previa de un monitor…).
        let over_image = response.contains_pointer();
        let Some(viewer) = self.viewer.as_ref() else { return };
        let Some(rect) = image_rect else {
            keyhook::set_grab(false);
            return;
        };

        // Ctrl+Alt+Inicio alterna la captura del teclado.
        if keyhook::take_release_request() {
            self.capture = !self.capture;
            if !self.capture {
                viewer.send(&Message::ReleaseAll);
                self.sent_mods = Modifiers::default();
            }
        }

        let use_hook = keyhook::installed();
        keyhook::set_grab(self.capture && use_hook);
        self.controlling = self.capture;

        // --- Ratón: posición normalizada 0..=65535 sobre la imagen remota. ---
        if let Some(pos) = ui.input(|i| i.pointer.hover_pos()) {
            if over_image && rect.contains(pos) {
                let nx = ((pos.x - rect.min.x) / rect.width() * 65535.0).clamp(0.0, 65535.0) as u16;
                let ny = ((pos.y - rect.min.y) / rect.height() * 65535.0).clamp(0.0, 65535.0) as u16;
                if self.last_mouse != Some((nx, ny)) {
                    viewer.send(&Message::MouseMove { x: nx, y: ny });
                    self.last_mouse = Some((nx, ny));
                }
            }
        }

        // --- Eventos (botones, rueda, teclado). ---
        let (events, mods) = ui.input(|i| (i.events.clone(), i.modifiers));
        // Respaldo de teclado por eventos de egui solo si no hay hook y el modo captura está activo.
        let kbd_fallback = !use_hook && self.capture;
        // Modificadores (solo en el respaldo sin hook): enviar los cambios de Ctrl/Shift/Alt como
        // pulsaciones de tecla. Se escribe en self.sent_mods mientras `viewer` sigue prestado.
        if kbd_fallback {
            let prev = self.sent_mods;
            let send_mod = |vk: u16, down: bool| {
                if let Some((sc, ext)) = keymap::vk_to_scancode(vk) {
                    viewer.send(&Message::Key { scancode: sc, extended: ext, down });
                }
            };
            if mods.ctrl != prev.ctrl {
                send_mod(keymap::VK_CONTROL, mods.ctrl);
            }
            if mods.shift != prev.shift {
                send_mod(keymap::VK_SHIFT, mods.shift);
            }
            if mods.alt != prev.alt {
                send_mod(keymap::VK_MENU, mods.alt);
            }
            self.sent_mods = mods;
        }
        for event in &events {
            match event {
                Event::PointerButton { button, pressed, pos, .. } => {
                    let Some(b) = map_button(*button) else { continue };
                    if *pressed && over_image && rect.contains(*pos) {
                        viewer.send(&Message::MouseButton { button: b, down: true });
                        self.remote_buttons.push(b);
                    } else if !*pressed && self.remote_buttons.contains(&b) {
                        viewer.send(&Message::MouseButton { button: b, down: false });
                        self.remote_buttons.retain(|x| *x != b);
                    }
                }
                Event::MouseWheel { delta, .. } if over_image => {
                    // Una muesca de rueda = 120; el delta de egui viene en líneas/puntos.
                    let dy = (delta.y * 120.0).round() as i32;
                    let dx = (delta.x * 120.0).round() as i32;
                    if dx != 0 || dy != 0 {
                        viewer.send(&Message::MouseWheel { dx, dy });
                    }
                }
                // El teclado con hook se reenvía por scancode desde keyhook; aquí solo el respaldo.
                Event::Text(text) if kbd_fallback && !mods.ctrl && !mods.alt && !mods.command => {
                    for ch in text.chars() {
                        viewer.send(&Message::Unicode { ch: ch as u32 });
                    }
                }
                Event::Key { key, pressed, .. } if kbd_fallback => {
                    // El texto imprimible sin modificadores ya se envía como Unicode; evita duplicar.
                    let is_shortcut = mods.ctrl || mods.alt || mods.command;
                    if keymap::is_text_key(*key) && !is_shortcut {
                        continue;
                    }
                    if let Some(vk) = keymap::egui_key_to_vk(*key) {
                        if let Some((sc, ext)) = keymap::vk_to_scancode(vk) {
                            viewer.send(&Message::Key { scancode: sc, extended: ext, down: *pressed });
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        ui.ctx().request_repaint_after(Duration::from_millis(500));
        // Sin esto, el hook de teclado no recibe nada mientras nuestra ventana está delante.
        keyhook::maintain();
        self.apply_theme(ui.ctx());
        // eframe muestra la ventana tras pintar el primer fotograma, así que se oculta en el siguiente.
        // Sin icono en la bandeja (tras unos segundos) se deja visible: si no, no habría cómo abrirla.
        if let Some(since) = self.start_in_tray {
            if ui.ctx().cumulative_frame_nr() >= 1 && crate::tray::active() {
                crate::tray::hide_main_quiet();
                self.start_in_tray = None;
            } else if since.elapsed() > Duration::from_secs(5) {
                self.start_in_tray = None;
            } else {
                ui.ctx().request_repaint_after(Duration::from_millis(50));
            }
        }
        // Comprobación automática de actualizaciones, una vez al arrancar.
        if !self.update_checked {
            self.update_checked = true;
            self.check_updates(ui.ctx());
        }
        // Cerrar la ventana la deja en la bandeja (sigue recibiendo conexiones). Solo se sale de
        // verdad con «Salir» del icono o al instalar una actualización.
        if ui.ctx().input(|i| i.viewport().close_requested()) && crate::tray::active() && !crate::tray::quitting() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::CancelClose);
            // Si estabas controlando otro equipo, esa sesión termina al cerrar su ventana.
            if let Some(v) = self.viewer.as_ref() {
                v.disconnect();
            }
            crate::tray::hide_main();
        }
        let critical = self.found_release().filter(|r| r.critical);
        self.status_strip(ui);
        // Actualización crítica: se obliga a instalar (fuera de una sesión activa, para no cortarla).
        if self.viewer.is_none() {
            if let Some(r) = critical {
                egui::CentralPanel::default().show(ui, |ui| self.mandatory_update(ui, r));
                return;
            }
        }
        self.consent_dialog(ui.ctx());
        if self.viewer.is_some() {
            egui::CentralPanel::default().show(ui, |ui| self.remote(ui));
        } else {
            let pal = Palette::of(ui.visuals().dark_mode);
            egui::Panel::left("side")
                .resizable(false)
                .exact_size(208.0)
                .frame(Frame::new().fill(pal.nav_bg).inner_margin(egui::Margin::symmetric(10, 0)))
                .show(ui, |ui| self.nav_rail(ui, &pal));
            egui::CentralPanel::default().show(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    Frame::new().inner_margin(egui::Margin::symmetric(16, 12)).show(ui, |ui| self.page_area(ui, &pal));
                });
            });
        }
    }
}

/// Ajusta un estilo (acento azul y redondeos) para el tema claro u oscuro.
fn tune_style(s: &mut egui::Style, dark: bool) {
    let accent = if dark { Color32::from_rgb(74, 144, 246) } else { Color32::from_rgb(26, 108, 224) };
    s.visuals.selection.bg_fill = accent.gamma_multiply(if dark { 0.45 } else { 0.30 });
    s.visuals.selection.stroke = Stroke::new(1.0, accent);
    s.visuals.hyperlink_color = accent;
    s.visuals.widgets.hovered.weak_bg_fill = accent.gamma_multiply(if dark { 0.30 } else { 0.18 });
    s.visuals.widgets.active.weak_bg_fill = accent;
    s.visuals.widgets.active.bg_fill = accent;
    let cr = CornerRadius::same(7);
    s.visuals.widgets.noninteractive.corner_radius = cr;
    s.visuals.widgets.inactive.corner_radius = cr;
    s.visuals.widgets.hovered.corner_radius = cr;
    s.visuals.widgets.active.corner_radius = cr;
    s.visuals.widgets.open.corner_radius = cr;
    s.visuals.window_corner_radius = CornerRadius::same(10);
    if !dark {
        // En claro, los campos de texto (blancos) desaparecían sobre las tarjetas blancas: borde
        // border-input (3,45:1, el mínimo para un campo es 3:1). En oscuro ya se distinguen por el fondo.
        s.visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, Color32::from_gray(0x8a));
    }
    s.spacing.item_spacing = egui::vec2(8.0, 8.0);
    s.spacing.button_padding = egui::vec2(12.0, 7.0);
    // Las ayudas (y la vista previa de monitores) aparecen antes: 250 ms en vez de 500.
    s.interaction.tooltip_delay = 0.25;
}

/// Botón «Complementos» de la barra de la sesión. Su texto refleja el estado de IGP_Soft y su menú
/// muestra las versiones de los dos equipos y permite abrirlo o cerrarlo.
fn plugins_button(ui: &mut egui::Ui, viewer: &Viewer, local: Option<&plugins::Installed>) {
    let (supported, state) = {
        let sh = viewer.shared();
        (sh.plugin_supported, sh.plugin_state.get(IGP_SOFT).cloned())
    };
    if !supported {
        ui.add_enabled(false, egui::Button::new("🔌 Complementos"))
            .on_disabled_hover_text(format!("El equipo remoto tiene una versión de {APP_NAME} sin complementos: actualízalo."));
        return;
    }
    let title = match &state {
        Some(PluginState::Opening | PluginState::Launching) => RichText::new("🔌 Abriendo IGP_Soft…").color(ORANGE),
        Some(PluginState::Open) => RichText::new("🔌 IGP_Soft conectado").color(GREEN),
        Some(PluginState::Error(_)) => RichText::new("🔌 Complementos ⚠").color(ORANGE),
        None => RichText::new("🔌 Complementos"),
    };
    ui.menu_button(title, |ui| plugins_menu(ui, viewer, local, state));
}

/// Centro de la vista dentro de la imagen: sin enseñar nada fuera de ella; centrada si cabe entera.
fn clamp_center(c: Pos2, half: Vec2, size: Vec2) -> Pos2 {
    let axis = |c: f32, half: f32, len: f32| if half * 2.0 >= len { len / 2.0 } else { c.clamp(half, len - half) };
    pos2(axis(c.x, half.x, size.x), axis(c.y, half.y, size.y))
}

/// Barras finas que indican qué parte de la pantalla remota se ve cuando no cabe entera.
fn scroll_indicators(painter: &egui::Painter, area: Rect, image: Rect) {
    let color = Color32::from_white_alpha(110);
    if image.width() > area.width() + 0.5 {
        let from = (area.min.x - image.min.x) / image.width();
        let to = (area.max.x - image.min.x) / image.width();
        let x0 = area.min.x + from * area.width();
        let x1 = area.min.x + to * area.width();
        painter.rect_filled(Rect::from_x_y_ranges(x0..=x1, area.max.y - 5.0..=area.max.y - 2.0), 2.0, color);
    }
    if image.height() > area.height() + 0.5 {
        let from = (area.min.y - image.min.y) / image.height();
        let to = (area.max.y - image.min.y) / image.height();
        let y0 = area.min.y + from * area.height();
        let y1 = area.min.y + to * area.height();
        painter.rect_filled(Rect::from_x_y_ranges(area.max.x - 5.0..=area.max.x - 2.0, y0..=y1), 2.0, color);
    }
}

/// Menú «🔍» de la sesión: ajuste de la pantalla remota y tamaño del puntero.
fn view_menu(
    ui: &mut egui::Ui,
    view: ViewMode,
    pct: f32,
    cursor_scale: f32,
    cursor_supported: bool,
    new_view: &mut Option<ViewMode>,
    new_cursor_scale: &mut Option<f32>,
) {
    let title = match view {
        ViewMode::Fit => format!("🔍 Ajustar ({pct:.0} %)"),
        ViewMode::FitWidth => format!("🔍 Al ancho ({pct:.0} %)"),
        ViewMode::Zoom(100) => "🔍 Tamaño real".to_string(),
        ViewMode::Zoom(p) => format!("🔍 {p} %"),
    };
    ui.menu_button(title, |ui| {
        ui.set_min_width(260.0);
        ui.label(RichText::new("Pantalla remota").strong());
        if ui.radio(view == ViewMode::Fit, "Ajustar a la ventana").clicked() {
            *new_view = Some(ViewMode::Fit);
        }
        if ui
            .radio(view == ViewMode::FitWidth, "Ajustar al ancho")
            .on_hover_text("Para monitores panorámicos y curvos: llena el ancho. Lleva el ratón al borde de arriba o de abajo para moverte.")
            .clicked()
        {
            *new_view = Some(ViewMode::FitWidth);
        }
        if ui
            .radio(view == ViewMode::Zoom(100), "Tamaño real (1:1)")
            .on_hover_text("Un píxel del equipo remoto por cada píxel de tu pantalla. Lleva el ratón a un borde para moverte.")
            .clicked()
        {
            *new_view = Some(ViewMode::Zoom(100));
        }
        ui.horizontal(|ui| {
            ui.label("Zoom");
            let down = ZOOM_STEPS.iter().rev().copied().find(|&s| (s as f32) < pct - 0.5);
            let up = ZOOM_STEPS.iter().copied().find(|&s| s as f32 > pct + 0.5);
            if ui.add_enabled(down.is_some(), egui::Button::new(" − ")).clicked() {
                *new_view = down.map(ViewMode::Zoom);
            }
            ui.label(RichText::new(format!("{pct:.0} %")).monospace());
            if ui.add_enabled(up.is_some(), egui::Button::new(" + ")).clicked() {
                *new_view = up.map(ViewMode::Zoom);
            }
        });
        ui.label(RichText::new("La resolución del equipo remoto no cambia.").small().color(Color32::GRAY));
        ui.separator();
        ui.label(RichText::new("Puntero").strong());
        if cursor_supported {
            for (k, name) in [(1.0, "Normal"), (1.5, "Grande"), (2.0, "Muy grande")] {
                if ui.radio(cursor_scale == k, name).clicked() {
                    *new_cursor_scale = Some(k);
                }
            }
        } else {
            ui.label(
                RichText::new(
                    "El otro equipo tiene una versión anterior de LCVDesk: el puntero va dentro de la imagen \
                     y se reduce con ella. Actualízalo para verlo siempre a tamaño real.",
                )
                .small()
                .color(Color32::GRAY),
            );
        }
    });
}

fn plugins_menu(ui: &mut egui::Ui, viewer: &Viewer, local: Option<&plugins::Installed>, state: Option<PluginState>) {
    ui.set_min_width(320.0);
    let remote = viewer.shared().remote_plugins.as_ref().map(|items| {
        items.iter().find(|p| p.id == IGP_SOFT).map(|p| p.version.clone()).unwrap_or_default()
    });
    ui.label(RichText::new("IGP_Soft").strong());
    ui.label(RichText::new("Maneja las pantallas del equipo remoto desde tu IGP_Soft.").small().color(Color32::GRAY));
    ui.add_space(4.0);
    let missing = |v: Option<&str>| match v {
        Some(v) if !v.is_empty() => RichText::new(v.to_string()),
        Some(_) => RichText::new("no instalado").color(ORANGE),
        None => RichText::new("consultando…").color(Color32::GRAY),
    };
    egui::Grid::new("plugin-versions").num_columns(2).spacing([12.0, 4.0]).show(ui, |ui| {
        ui.label("Este equipo");
        ui.label(missing(Some(local.map_or("", |l| l.version.as_str()))));
        ui.end_row();
        ui.label("Equipo remoto");
        ui.label(missing(remote.as_deref()));
        ui.end_row();
    });
    ui.add_space(6.0);

    match &state {
        Some(PluginState::Opening) => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Abriendo IGP_Soft en el equipo remoto…");
            });
            return;
        }
        Some(PluginState::Launching) => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Abriendo IGP_Soft en este equipo…");
            });
            return;
        }
        Some(PluginState::Open) => {
            ui.colored_label(GREEN, "● Conectado: usa la ventana de IGP_Soft «Controlando…».");
            if ui.button("Cerrar IGP_Soft remoto").clicked() {
                viewer.close_plugin(IGP_SOFT);
            }
            return;
        }
        Some(PluginState::Error(text)) => {
            ui.colored_label(RED, text);
            ui.add_space(4.0);
        }
        None => {}
    }

    // Comprobaciones antes de abrir (contrato: los dos equipos con la misma versión).
    let local_version = local.map(|l| l.version.as_str()).unwrap_or("");
    let problem = match remote.as_deref() {
        _ if local.is_none() => Some("Instala IGP_Soft en este equipo.".to_string()),
        None => None,
        Some("") => Some("Instala IGP_Soft en el equipo remoto.".to_string()),
        Some(r) if !plugins::same_version(local_version, r) => Some(format!(
            "Las versiones no coinciden (aquí {local_version}, allí {r}). Instala la misma versión en los dos equipos."
        )),
        Some(_) => None,
    };
    if let Some(p) = &problem {
        ui.colored_label(ORANGE, p);
        ui.hyperlink_to("Descargar IGP_Soft", plugins::IGP_SOFT_DOWNLOAD);
    }
    let ready = problem.is_none() && remote.is_some();
    if ui.add_enabled(ready, egui::Button::new("Abrir IGP_Soft")).clicked() {
        viewer.open_plugin(IGP_SOFT);
    }
}

fn section_header(ui: &mut egui::Ui, text: &str, pal: &Palette) {
    ui.label(RichText::new(text.to_uppercase()).small().strong().color(pal.text_muted));
}

/// Etiqueta de una fila de opciones («Tema», «Canal»): ancho fijo y la altura de un botón, para que
/// quede centrada con los botones que la siguen.
fn setting_label(ui: &mut egui::Ui, pal: &Palette, text: &str) {
    let h = ui.spacing().interact_size.y.max(ui.text_style_height(&egui::TextStyle::Button) + 14.0);
    ui.add_sized([56.0, h], egui::Label::new(RichText::new(text).color(pal.text_muted)));
}

/// Encabezado de página: título y una línea que explica para qué sirve.
fn page_header(ui: &mut egui::Ui, pal: &Palette, title: &str, subtitle: &str) {
    ui.label(RichText::new(title).strong().size(20.0).color(pal.text_strong));
    ui.label(RichText::new(subtitle).color(pal.text_muted));
    ui.add_space(16.0);
}

/// Tarjeta de ajustes: título, explicación opcional y sus controles.
fn card(ui: &mut egui::Ui, pal: &Palette, title: &str, desc: Option<&str>, add: impl FnOnce(&mut egui::Ui)) {
    Frame::new()
        .fill(pal.card_bg)
        .stroke(Stroke::new(1.0, pal.card_border))
        .corner_radius(10)
        .inner_margin(16)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(title).strong().size(15.0).color(pal.text_strong));
            if let Some(d) = desc {
                ui.label(RichText::new(d).small().color(pal.text_muted));
            }
            ui.add_space(6.0);
            add(ui);
        });
    ui.add_space(12.0);
}

/// Entrada de la barra de navegación (36 px). La seleccionada lleva fondo y una barra de acento a la
/// izquierda, así que no depende solo del color. `badge`: punto de aviso a la derecha.
fn nav_item(ui: &mut egui::Ui, icon: &str, label: &str, selected: bool, badge: Option<Color32>, pal: &Palette) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 36.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, selected, label));
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let fill = if selected {
            pal.nav_selected_bg
        } else if resp.hovered() {
            pal.nav_hover_bg
        } else {
            Color32::TRANSPARENT
        };
        painter.rect_filled(rect, CornerRadius::same(7), fill);
        if selected {
            let bar = Rect::from_min_size(rect.min + egui::vec2(0.0, 8.0), egui::vec2(3.0, rect.height() - 16.0));
            painter.rect_filled(bar, CornerRadius::same(2), pal.accent);
        }
        if resp.has_focus() {
            painter.rect_stroke(rect, CornerRadius::same(7), Stroke::new(2.0, pal.accent), egui::StrokeKind::Inside);
        }
        let color = if selected { pal.nav_selected_text } else { pal.text_strong };
        let mid = rect.left_center();
        painter.text(mid + egui::vec2(14.0, 0.0), egui::Align2::LEFT_CENTER, icon, egui::FontId::proportional(16.0), color);
        painter.text(mid + egui::vec2(42.0, 0.0), egui::Align2::LEFT_CENTER, label, egui::FontId::proportional(14.0), color);
        if let Some(c) = badge {
            painter.circle_filled(rect.right_center() - egui::vec2(14.0, 0.0), 4.0, c);
        }
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

#[derive(Default)]
struct CardActions {
    connect: bool,
    favorite: bool,
    remove: bool,
}

/// Dibuja una tarjeta de equipo y devuelve qué botones se pulsaron.
/// `favorite` es `None` para equipos de la red (sin estrella/quitar) o `Some(fav)` para recientes.
fn device_card(ui: &mut egui::Ui, pal: &Palette, name: &str, addr: &str, online: bool, busy: bool, favorite: Option<bool>) -> CardActions {
    let mut act = CardActions::default();
    Frame::new().fill(pal.card_bg).stroke(Stroke::new(1.0, pal.card_border)).corner_radius(10).inner_margin(12).show(ui, |ui| {
        ui.set_width(168.0);
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("🖥").size(22.0));
                ui.add_space(2.0);
                ui.colored_label(if online { pal.success_text } else { Color32::from_gray(110) }, "●");
                if busy {
                    ui.label(RichText::new("ocupado").small().color(pal.warning_text));
                }
            });
            ui.add_space(4.0);
            ui.label(RichText::new(truncate(name, 22)).strong().size(15.0).color(pal.text_strong));
            ui.label(RichText::new(addr).small().color(pal.text_muted));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                act.connect = ui.button(RichText::new("Conectar").strong()).clicked();
                if let Some(fav) = favorite {
                    // «★/☆» no están en la fuente de egui (salía un rectángulo vacío).
                    let star = RichText::new("⭐").color(if fav { pal.warning_text } else { pal.text_muted });
                    let tip = if fav { "Quitar de favoritos" } else { "Marcar como favorito" };
                    if ui.button(star).on_hover_text(tip).clicked() {
                        act.favorite = true;
                    }
                    if ui.button("✕").on_hover_text("Quitar de recientes").clicked() {
                        act.remove = true;
                    }
                }
            });
        });
    });
    act
}

/// Colores de la interfaz, de los tokens validados en replica/design/tokens*.json (0 fallos de
/// contraste AA en claro y oscuro): selector de monitores, navegación y tarjetas de ajustes.
struct Palette {
    surface: Color32,
    border_control: Color32,
    accent: Color32,
    on_accent: Color32,
    hover_bg: Color32,
    hover_text: Color32,
    text_strong: Color32,
    text_muted: Color32,
    nav_bg: Color32,
    nav_hover_bg: Color32,
    nav_selected_bg: Color32,
    nav_selected_text: Color32,
    card_bg: Color32,
    card_border: Color32,
    success_text: Color32,
    warning_text: Color32,
    danger_text: Color32,
}

impl Palette {
    fn of(dark: bool) -> Self {
        let g = Color32::from_gray;
        if dark {
            Self {
                surface: g(0x32),
                border_control: g(0x85),
                accent: Color32::from_rgb(0x4a, 0x90, 0xf6),
                // Blanco sobre este azul da 3,2:1 (falla AA); azul marino da 5,2:1.
                on_accent: Color32::from_rgb(0x0b, 0x1f, 0x3a),
                hover_bg: Color32::from_rgb(0x29, 0x3e, 0x5d),
                hover_text: g(0xf5),
                text_strong: g(0xd7),
                text_muted: g(0xa0),
                nav_bg: g(0x14),
                nav_hover_bg: g(0x26),
                nav_selected_bg: Color32::from_rgb(0x29, 0x3e, 0x5d),
                nav_selected_text: Color32::from_rgb(0xd6, 0xe6, 0xff),
                card_bg: g(0x23),
                card_border: g(0x36),
                success_text: Color32::from_rgb(0x5c, 0xc7, 0x7f),
                warning_text: Color32::from_rgb(0xe3, 0xb2, 0x5a),
                danger_text: Color32::from_rgb(0xf0, 0x85, 0x7d),
            }
        } else {
            Self {
                surface: g(0xe6),
                border_control: g(0x76),
                accent: Color32::from_rgb(0x1a, 0x6c, 0xe0),
                on_accent: Color32::WHITE,
                hover_bg: Color32::from_rgb(0xd0, 0xdf, 0xf4),
                hover_text: Color32::BLACK,
                text_strong: g(0x3c),
                text_muted: g(0x6e),
                nav_bg: g(0xf2),
                nav_hover_bg: g(0xe1),
                nav_selected_bg: Color32::from_rgb(0xd0, 0xdf, 0xf4),
                nav_selected_text: Color32::from_rgb(0x0f, 0x47, 0x96),
                card_bg: Color32::WHITE,
                card_border: g(0xd4),
                success_text: Color32::from_rgb(0x1e, 0x7a, 0x3e),
                warning_text: Color32::from_rgb(0x87, 0x54, 0x00),
                danger_text: Color32::from_rgb(0xb3, 0x26, 0x1e),
            }
        }
    }
}

/// "Monitor 2 · 1920×1080 · principal".
fn monitor_caption(d: &lcv_proto::DisplayInfo, sep: &str) -> String {
    let primary = if d.primary { format!("{sep}principal") } else { String::new() };
    format!("Monitor {}{sep}{}×{}{primary}", d.index + 1, d.width, d.height)
}

/// Botón numerado de un monitor remoto (30×24): azul el que se está viendo, gris el resto, resaltado
/// al pasar el cursor y con anillo de foco para el teclado.
fn monitor_chip(ui: &mut egui::Ui, d: &lcv_proto::DisplayInfo, active: bool, pal: &Palette) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(30.0, 24.0), egui::Sense::click());
    let label = monitor_caption(d, ", ");
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, active, &label));
    if ui.is_rect_visible(rect) {
        let hot = resp.hovered() || resp.has_focus();
        let (fill, stroke, text) = if active {
            (pal.accent, Stroke::NONE, pal.on_accent)
        } else if hot {
            (pal.hover_bg, Stroke::new(1.0, pal.accent), pal.hover_text)
        } else {
            (pal.surface, Stroke::new(1.0, pal.border_control), pal.text_strong)
        };
        let painter = ui.painter();
        painter.rect(rect, CornerRadius::same(6), fill, stroke, egui::StrokeKind::Inside);
        if resp.has_focus() {
            painter.rect_stroke(rect.expand(2.0), CornerRadius::same(8), Stroke::new(2.0, pal.accent), egui::StrokeKind::Outside);
        }
        let number = (d.index + 1).to_string();
        painter.text(rect.center(), egui::Align2::CENTER_CENTER, number, egui::FontId::proportional(13.0), text);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Vista previa de un monitor (≤ 240×180, en su proporción) con su pie. Sin imagen todavía: un
/// recuadro con spinner; si el host es antiguo y no sabe enviarlas, un aviso.
fn monitor_preview(ui: &mut egui::Ui, d: &lcv_proto::DisplayInfo, tex: Option<&TextureHandle>, supported: bool, pal: &Palette) {
    let aspect = d.height.max(1) as f32 / d.width.max(1) as f32;
    let (mut w, mut h) = (240.0, 240.0 * aspect);
    if h > 180.0 {
        (w, h) = (180.0 / aspect, 180.0);
    }
    let size = egui::vec2(w, h);
    // Siempre en columna (imagen y debajo el pie), sea cual sea la disposición del contenedor.
    ui.vertical(|ui| {
        ui.set_max_width(w);
        match tex {
            Some(t) => {
                ui.add(egui::Image::new(egui::load::SizedTexture::new(t.id(), size)).corner_radius(6));
            }
            None if !supported => {
                ui.add(egui::Label::new(format!("Actualiza {APP_NAME} en el equipo remoto para ver la vista previa.")).wrap());
            }
            None => {
                let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                ui.painter().rect_filled(rect, CornerRadius::same(6), pal.surface);
                // paint_at solo pinta: ui.put movería el cursor y el pie quedaría encima del recuadro.
                egui::Spinner::new().paint_at(ui, egui::Rect::from_center_size(rect.center(), egui::vec2(22.0, 22.0)));
            }
        }
        ui.label(RichText::new(monitor_caption(d, " · ")).small().color(pal.text_muted));
    });
}

fn map_button(b: PointerButton) -> Option<MouseButton> {
    match b {
        PointerButton::Primary => Some(MouseButton::Left),
        PointerButton::Secondary => Some(MouseButton::Right),
        PointerButton::Middle => Some(MouseButton::Middle),
        PointerButton::Extra1 => Some(MouseButton::Back),
        PointerButton::Extra2 => Some(MouseButton::Forward),
    }
}

/// Recorta un texto largo (notas de la versión) para mostrarlo en la interfaz.
fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        s.chars().take(max).collect::<String>() + "…"
    }
}

/// IP local de la interfaz con ruta por defecto (no envía paquetes).
fn local_ip() -> Option<String> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("8.8.8.8:80").ok()?;
    Some(socket.local_addr().ok()?.ip().to_string())
}

use fleet_core::HostStatus;
use gpui_kit::*;
use std::sync::Arc;

pub(crate) const MACHINE_ICONS: [(&str, &str, &str); 10] = [
    ("auto", "Авто", "Auto"),
    ("pc", "ПК", "PC"),
    ("tower", "Башня", "Tower"),
    ("laptop", "Ноутбук", "Laptop"),
    ("mini", "Mac mini", "Mac mini"),
    ("studio", "Mac Studio", "Mac Studio"),
    ("rack", "Сервер", "Server"),
    ("nas", "Хранилище", "NAS"),
    ("desktop", "Моноблок", "All-in-one"),
    ("board", "Плата", "Board"),
];

// Render the multicolour illustrations once, including for the first screenshot frame.
#[derive(Clone)]
pub(crate) struct Artwork {
    pub laptop: Arc<RenderImage>,
    pub hub: Arc<RenderImage>,
    tower: Arc<RenderImage>,
    pc: Arc<RenderImage>,
    studio: Arc<RenderImage>,
    rack: Arc<RenderImage>,
    nas: Arc<RenderImage>,
    desktop: Arc<RenderImage>,
    board: Arc<RenderImage>,
    mini: Arc<RenderImage>,
}

impl Global for Artwork {}
impl Artwork {
    pub fn shared(cx: &mut App) -> Self {
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self::new(cx));
        }
        cx.global::<Self>().clone()
    }
    fn new(cx: &App) -> Self {
        let renderer = cx.svg_renderer();
        #[cfg(feature = "screenshots")]
        let scale = crate::screenshots::SCALE;
        #[cfg(not(feature = "screenshots"))]
        let scale = 2.;
        let draw = |bytes: &[u8]| {
            renderer
                .render_single_frame(bytes, scale)
                .expect("valid Fleet illustration")
        };
        Self {
            laptop: draw(include_bytes!("art/laptop.svg")),
            hub: draw(include_bytes!("art/hub.svg")),
            tower: draw(include_bytes!("art/tower.svg")),
            pc: draw(include_bytes!("art/pc.svg")),
            studio: draw(include_bytes!("art/studio.svg")),
            rack: draw(include_bytes!("art/rack.svg")),
            nas: draw(include_bytes!("art/nas.svg")),
            desktop: draw(include_bytes!("art/desktop.svg")),
            board: draw(include_bytes!("art/board.svg")),
            mini: draw(include_bytes!("art/mini.svg")),
        }
    }

    pub fn machine(
        &self,
        ctrl: &crate::controller::FleetController,
        host: &HostStatus,
        selected: bool,
        side: f32,
    ) -> Img {
        let id = ctrl
            .machine_icons
            .get(&host.name)
            .map_or("auto", String::as_str);
        self.device_icon(id, host.is_linux_tower(), &host.cpu_model, selected, side)
    }

    pub fn device_icon(
        &self,
        id: &str,
        linux: bool,
        model: &str,
        selected: bool,
        side: f32,
    ) -> Img {
        let image = match id {
            "pc" => &self.pc,
            "tower" => &self.tower,
            "laptop" => &self.laptop,
            "mini" => &self.mini,
            "studio" => &self.studio,
            "rack" => &self.rack,
            "nas" => &self.nas,
            "desktop" => &self.desktop,
            "board" => &self.board,
            _ if linux && selected => &self.tower,
            _ if linux => &self.pc,
            _ if ["Ultra", "Max", "Studio"]
                .iter()
                .any(|token| model.contains(token)) =>
            {
                &self.studio
            }
            _ => &self.mini,
        };
        img(image.clone())
            .size(px(side))
            .object_fit(ObjectFit::Contain)
            .flex_shrink_0()
    }
}

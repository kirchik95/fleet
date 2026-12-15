use fleet_core::HostStatus;
use gpui_kit::*;
use std::sync::{Arc, OnceLock};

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IconKind {
    Laptop = 0,
    Hub = 1,
    Tower = 2,
    Pc = 3,
    Studio = 4,
    Rack = 5,
    Nas = 6,
    Desktop = 7,
    Board = 8,
    Mini = 9,
}

impl IconKind {
    const COUNT: usize = 10;

    fn bytes(self) -> &'static [u8] {
        match self {
            Self::Laptop => include_bytes!("art/laptop.svg"),
            Self::Hub => include_bytes!("art/hub.svg"),
            Self::Tower => include_bytes!("art/tower.svg"),
            Self::Pc => include_bytes!("art/pc.svg"),
            Self::Studio => include_bytes!("art/studio.svg"),
            Self::Rack => include_bytes!("art/rack.svg"),
            Self::Nas => include_bytes!("art/nas.svg"),
            Self::Desktop => include_bytes!("art/desktop.svg"),
            Self::Board => include_bytes!("art/board.svg"),
            Self::Mini => include_bytes!("art/mini.svg"),
        }
    }

    fn resolve(id: &str, linux: bool, model: &str, selected: bool) -> Self {
        match id {
            "pc" => Self::Pc,
            "tower" => Self::Tower,
            "laptop" => Self::Laptop,
            "mini" => Self::Mini,
            "studio" => Self::Studio,
            "rack" => Self::Rack,
            "nas" => Self::Nas,
            "desktop" => Self::Desktop,
            "board" => Self::Board,
            _ if linux && selected => Self::Tower,
            _ if linux => Self::Pc,
            _ if ["Ultra", "Max", "Studio"]
                .iter()
                .any(|token| model.contains(token)) =>
            {
                Self::Studio
            }
            _ => Self::Mini,
        }
    }
}

// Rasterize each multicolour illustration lazily on first use and cache it for reuse.
#[derive(Clone)]
pub(crate) struct Artwork {
    renderer: SvgRenderer,
    scale: f32,
    slots: Arc<[OnceLock<Arc<RenderImage>>; IconKind::COUNT]>,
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
        #[cfg(feature = "screenshots")]
        let scale = crate::screenshots::SCALE;
        #[cfg(not(feature = "screenshots"))]
        let scale = 2.;
        Self {
            renderer: cx.svg_renderer(),
            scale,
            slots: Arc::new(std::array::from_fn(|_| OnceLock::new())),
        }
    }

    fn get(&self, kind: IconKind) -> Arc<RenderImage> {
        self.slots[kind as usize]
            .get_or_init(|| {
                self.renderer
                    .render_single_frame(kind.bytes(), self.scale)
                    .expect("valid Fleet illustration")
            })
            .clone()
    }

    pub fn laptop(&self) -> Arc<RenderImage> {
        self.get(IconKind::Laptop)
    }

    pub fn hub(&self) -> Arc<RenderImage> {
        self.get(IconKind::Hub)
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
        let image = self.get(IconKind::resolve(id, linux, model, selected));
        img(image)
            .size(px(side))
            .object_fit(ObjectFit::Contain)
            .flex_shrink_0()
    }
}

#[cfg(test)]
mod tests {
    use super::IconKind;

    #[test]
    fn icon_resolution_matches_explicit_ids_and_hardware_defaults() {
        assert_eq!(IconKind::resolve("nas", false, "", false), IconKind::Nas);
        assert_eq!(IconKind::resolve("auto", true, "", false), IconKind::Pc);
        assert_eq!(IconKind::resolve("auto", true, "", true), IconKind::Tower);
        assert_eq!(
            IconKind::resolve("auto", false, "Apple M2 Max", false),
            IconKind::Studio
        );
        assert_eq!(
            IconKind::resolve("auto", false, "Apple M4", false),
            IconKind::Mini
        );
    }
}

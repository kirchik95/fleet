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

// Yellow case of a highlighted machine.
const TOP: &str = "#FFDA8F";
const PANEL: &str = "#FFC15C";
const FRONT: &str = "#FFBF55";
const SIDE: &str = "#FFAF33";
const LINE: &str = "#A55900";
const RIM: &str = "#70410B";
const EDGE: &str = "#563100";
const INK: &str = "#513112";
const LOGO: &str = "#FFFFFF";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IconKind {
    Laptop = 0,
    Hub = 1,
    Pc = 2,
    Studio = 3,
    Rack = 4,
    Nas = 5,
    Desktop = 6,
    Board = 7,
    Mini = 8,
}

impl IconKind {
    const COUNT: usize = 9;

    fn svg(self) -> &'static str {
        match self {
            Self::Laptop => include_str!("art/laptop.svg"),
            Self::Hub => include_str!("art/hub.svg"),
            Self::Pc => include_str!("art/pc.svg"),
            Self::Studio => include_str!("art/studio.svg"),
            Self::Rack => include_str!("art/rack.svg"),
            Self::Nas => include_str!("art/nas.svg"),
            Self::Desktop => include_str!("art/desktop.svg"),
            Self::Board => include_str!("art/board.svg"),
            Self::Mini => include_str!("art/mini.svg"),
        }
    }

    /// Case colours of the drawing, each with its yellow counterpart.
    fn highlight(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Laptop => &[
                ("#EDF0F4", TOP),
                ("#DCE2E9", PANEL),
                ("#99A7B6", SIDE),
                ("#A7B4BE", SIDE),
                ("#334353", EDGE),
                ("#28323A", EDGE),
                ("#475363", RIM),
                ("#28323D", INK),
                ("#616F80", LINE),
                ("#66707D", LINE),
                ("#7A8797", LINE),
            ],
            Self::Hub => &[],
            Self::Pc => &[
                ("#F2F5F9", TOP),
                ("#D6DEE7", FRONT),
                ("#BBC6D2", SIDE),
                ("#D4DDE7", PANEL),
                ("#D0DBE5", "#FFBE4A"),
                ("#263442", EDGE),
                ("#364452", RIM),
                ("#4B5B6E", INK),
                ("#647588", LINE),
                ("#6B7A8A", "#B96A06"),
                ("#788798", "#9C5200"),
                ("#8292A4", LOGO),
            ],
            Self::Studio => &[
                ("#F0F4F8", TOP),
                ("#B4C0CC", SIDE),
                ("#4A5866", EDGE),
                ("#475565", RIM),
                ("#3D4652", INK),
                ("#3B4552", INK),
                ("#627181", INK),
                ("#637382", LINE),
                ("#657280", LINE),
                ("#95A0AC", LOGO),
            ],
            Self::Rack => &[
                ("#F4F7FA", TOP),
                ("#E9EFF5", TOP),
                ("#DFE6EF", FRONT),
                ("#E8EDF3", PANEL),
                ("#AEBBC9", SIDE),
                ("#394959", EDGE),
                ("#2B3744", EDGE),
                ("#384755", EDGE),
                ("#4A5866", RIM),
                ("#516171", INK),
                ("#607183", LINE),
                ("#96A4B5", LINE),
                ("#BAC6D2", LINE),
            ],
            Self::Nas => &[
                ("#F5F7FA", TOP),
                ("#DEE6EE", FRONT),
                ("#CED6DF", PANEL),
                ("#ACBAC9", SIDE),
                ("#405061", EDGE),
                ("#475565", RIM),
                ("#586779", INK),
                ("#394857", INK),
                ("#637584", LINE),
                ("#E8EEF4", LOGO),
            ],
            Self::Desktop => &[
                ("#F4F7FA", TOP),
                ("#E0E7EE", TOP),
                ("#D9E1E9", FRONT),
                ("#CAD5E0", PANEL),
                ("#A8B5C4", SIDE),
                ("#A2B0C0", SIDE),
                ("#9BA9B8", SIDE),
                ("#364452", EDGE),
                ("#384755", EDGE),
                ("#465563", EDGE),
                ("#485669", EDGE),
                ("#455667", EDGE),
                ("#475565", RIM),
                ("#566576", RIM),
                ("#6C7884", INK),
            ],
            Self::Board => &[
                ("#74A38A", PANEL),
                ("#3C695A", SIDE),
                ("#244A42", EDGE),
                ("#394C44", INK),
                ("#B8D7AA", LINE),
                ("#D3DDC8", LINE),
                ("#ECD184", LOGO),
            ],
            Self::Mini => &[
                ("#F5F7FA", TOP),
                ("#BCC5D0", SIDE),
                ("#4A5866", EDGE),
                ("#475565", RIM),
                ("#3D4652", INK),
                ("#3B4552", INK),
                ("#637080", INK),
                ("#657280", LINE),
                ("#97A2B0", LOGO),
            ],
        }
    }

    fn highlighted_svg(self) -> String {
        self.highlight()
            .iter()
            .fold(self.svg().to_owned(), |svg, (from, to)| {
                svg.replace(from, to)
            })
    }

    /// Returns the drawing and whether it is always yellow.
    fn resolve(id: &str, linux: bool, model: &str) -> (Self, bool) {
        let kind = match id {
            "pc" => Self::Pc,
            "tower" => return (Self::Pc, true),
            "laptop" => Self::Laptop,
            "mini" => Self::Mini,
            "studio" => Self::Studio,
            "rack" => Self::Rack,
            "nas" => Self::Nas,
            "desktop" => Self::Desktop,
            "board" => Self::Board,
            _ if linux => Self::Pc,
            _ if ["Ultra", "Max", "Studio"]
                .iter()
                .any(|token| model.contains(token)) =>
            {
                Self::Studio
            }
            _ => Self::Mini,
        };
        (kind, false)
    }
}

// Rasterize each multicolour illustration lazily on first use and cache it for reuse.
#[derive(Clone)]
pub(crate) struct Artwork {
    renderer: SvgRenderer,
    scale: f32,
    slots: Arc<[[OnceLock<Arc<RenderImage>>; 2]; IconKind::COUNT]>,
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
            slots: Arc::new(std::array::from_fn(|_| Default::default())),
        }
    }

    fn get(&self, kind: IconKind, highlighted: bool) -> Arc<RenderImage> {
        self.slots[kind as usize][usize::from(highlighted)]
            .get_or_init(|| {
                let svg = if highlighted {
                    kind.highlighted_svg()
                } else {
                    kind.svg().to_owned()
                };
                self.renderer
                    .render_single_frame(svg.as_bytes(), self.scale)
                    .expect("valid Fleet illustration")
            })
            .clone()
    }

    pub fn laptop(&self) -> Arc<RenderImage> {
        self.get(IconKind::Laptop, false)
    }

    pub fn hub(&self) -> Arc<RenderImage> {
        self.get(IconKind::Hub, false)
    }

    pub fn machine(
        &self,
        ctrl: &crate::controller::FleetController,
        host: &HostStatus,
        highlighted: bool,
        side: f32,
    ) -> Img {
        let id = ctrl
            .machine_icons
            .get(&host.name)
            .map_or("auto", String::as_str);
        self.device_icon(
            id,
            host.is_linux_tower(),
            &host.cpu_model,
            highlighted,
            side,
        )
    }

    /// The distance from the centre of the drawing to its visible edge in this direction,
    /// as a share of the side.
    pub fn reach(
        &self,
        ctrl: &crate::controller::FleetController,
        host: &HostStatus,
        direction: (f32, f32),
    ) -> f32 {
        let id = ctrl
            .machine_icons
            .get(&host.name)
            .map_or("auto", String::as_str);
        let (kind, yellow) = IconKind::resolve(id, host.is_linux_tower(), &host.cpu_model);
        let image = self.get(kind, yellow);
        let size = image.size(0);
        let size = (size.width.0 as usize, size.height.0 as usize);
        image
            .as_bytes(0)
            .map_or(0., |pixels| reach(pixels, size, direction))
    }

    pub fn device_icon(
        &self,
        id: &str,
        linux: bool,
        model: &str,
        highlighted: bool,
        side: f32,
    ) -> Img {
        let (kind, yellow) = IconKind::resolve(id, linux, model);
        img(self.get(kind, highlighted || yellow))
            .size(px(side))
            .object_fit(ObjectFit::Contain)
            .flex_shrink_0()
    }
}

/// Every pixel has four bytes. The last one is the opacity.
fn reach(pixels: &[u8], (width, height): (usize, usize), (dx, dy): (f32, f32)) -> f32 {
    let side = width.max(height);
    let solid = |distance: &usize| {
        let x = width as f32 / 2. + dx * *distance as f32;
        let y = height as f32 / 2. + dy * *distance as f32;
        let inside = x >= 0. && y >= 0. && (x as usize) < width && (y as usize) < height;
        inside && pixels[(y as usize * width + x as usize) * 4 + 3] > 127
    };
    // Look from the outside, because a drawing can have gaps.
    let edge = (0..side).rev().find(solid).unwrap_or(0);
    edge as f32 / side as f32
}

#[cfg(test)]
mod tests {
    use super::{IconKind, MACHINE_ICONS, SIDE, reach};

    #[test]
    fn the_edge_of_a_drawing_depends_on_the_direction() {
        // Ten by six pixels. Columns 2 to 8 are solid, with a gap at column 6.
        let size = (10, 6);
        let mut pixels = vec![0; size.0 * size.1 * 4];
        for y in 0..size.1 {
            for x in [2, 3, 4, 5, 7, 8] {
                pixels[(y * size.0 + x) * 4 + 3] = 255;
            }
        }
        assert_eq!(reach(&pixels, size, (-1., 0.)), 0.3);
        assert_eq!(reach(&pixels, size, (1., 0.)), 0.3);
        assert_eq!(reach(&pixels, size, (0., 1.)), 0.2);
        assert_eq!(reach(&vec![0; pixels.len()], size, (1., 0.)), 0.);
    }

    #[test]
    fn icon_resolution_matches_explicit_ids_and_hardware_defaults() {
        let resolve = IconKind::resolve;
        assert_eq!(resolve("nas", false, ""), (IconKind::Nas, false));
        assert_eq!(resolve("tower", false, ""), (IconKind::Pc, true));
        assert_eq!(resolve("auto", true, ""), (IconKind::Pc, false));
        assert_eq!(
            resolve("auto", false, "Apple M2 Max"),
            (IconKind::Studio, false)
        );
        assert_eq!(resolve("auto", false, "Apple M4"), (IconKind::Mini, false));
    }

    #[test]
    fn every_machine_has_a_yellow_drawing() {
        for (id, _, _) in MACHINE_ICONS {
            let (kind, _) = IconKind::resolve(id, false, "");
            for (from, _) in kind.highlight() {
                assert!(kind.svg().contains(from), "{kind:?} has no {from}");
            }
            let svg = kind.highlighted_svg();
            assert!(svg.contains(SIDE), "{kind:?} keeps its grey case");
        }
    }
}

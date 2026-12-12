use eframe::egui::{self, Color32, Painter, Pos2, Rect, Response, Sense, Shape, Stroke, Ui, Vec2};

#[derive(Clone, Copy)]
pub(super) enum Icon {
    Check,
    Reload,
    Search,
    Language,
    Rewind { seconds: u8, forward: bool },
    Play,
    Pause,
    Stop,
    Volume,
    Muted,
    Settings,
    PictureInPicture,
    ReturnToPlayer,
    Multistream,
    FeaturedGrid,
    Clip,
    Fullscreen,
    Theater,
    ExitFullscreen,
    Channel,
    Chat,
    Close,
    Live,
    User,
    Link,
    Telegram,
    Discord,
    Donation,
    YouTube,
    Instagram,
    TikTok,
    X,
    Partner,
    Affiliate,
    Extension,
    Calendar,
    Heart,
    Gift,
    Star,
    Share,
    Bell,
    Message,
    Megaphone,
    Bits,
    More,
    Back,
    SignIn,
    SignOut,
}

impl Icon {
    pub fn paint(self, painter: &Painter, rect: Rect, color: Color32) {
        let point = |x: f32, y: f32| {
            Pos2::new(
                rect.left() + rect.width() * x / 24.,
                rect.top() + rect.height() * y / 24.,
            )
        };
        let stroke = Stroke::new((rect.width() / 12.).max(1.3), color);
        let line = |pts: &[(f32, f32)]| {
            painter.add(Shape::line(
                pts.iter().map(|&(x, y)| point(x, y)).collect(),
                stroke,
            ));
        };
        let fill = |pts: &[(f32, f32)]| {
            painter.add(Shape::convex_polygon(
                pts.iter().map(|&(x, y)| point(x, y)).collect(),
                color,
                Stroke::NONE,
            ));
        };
        let bar = |x: f32, y: f32, w: f32, h: f32| {
            painter.rect_filled(
                Rect::from_min_max(point(x, y), point(x + w, y + h)),
                0.,
                color,
            );
        };
        let circle = |x: f32, y: f32, r: f32| {
            painter.circle_stroke(point(x, y), r * rect.width() / 24., stroke);
        };
        match self {
            Icon::Check => line(&[(4., 12.), (9., 17.), (20., 6.)]),
            Icon::Reload => {
                let points = (0..=24)
                    .map(|i| {
                        let angle = 0.6 + i as f32 / 24. * 5.3;
                        point(12. + angle.cos() * 8., 12. + angle.sin() * 8.)
                    })
                    .collect();
                painter.add(Shape::line(points, stroke));
                line(&[(20., 3.), (20., 9.), (14., 9.)]);
            }
            Icon::Rewind { seconds, forward } => {
                let x = |x: f32| if forward { 24. - x } else { x };
                let points = (0..=18)
                    .map(|i| {
                        let angle = (i as f32 / 18.) * 4.85 - 2.45;
                        point(x(12. + angle.cos() * 10.), 12. + angle.sin() * 10.)
                    })
                    .collect();
                painter.add(Shape::line(points, stroke));
                line(&[(x(4.), 1.), (x(4.), 7.5), (x(10.), 7.5)]);
                painter.text(
                    point(12.5, 12.5),
                    egui::Align2::CENTER_CENTER,
                    seconds,
                    egui::FontId::proportional(rect.width() * 0.42),
                    color,
                );
            }
            Icon::Partner => {
                fill(&[
                    (12., 0.8),
                    (18.6, 3.4),
                    (22.8, 8.6),
                    (22.8, 15.4),
                    (18.6, 20.6),
                    (12., 23.2),
                    (5.4, 20.6),
                    (1.2, 15.4),
                    (1.2, 8.6),
                    (5.4, 3.4),
                ]);
                painter.add(Shape::line(
                    vec![point(7., 12.), point(10.5, 15.5), point(17., 8.5)],
                    Stroke::new(
                        (rect.width() * 0.13).max(1.4),
                        Color32::from_rgb(27, 16, 43),
                    ),
                ));
            }
            Icon::Affiliate => {
                line(&[(12., 2.), (21., 12.), (12., 22.), (3., 12.), (12., 2.)]);
                line(&[(7.5, 12.), (10.5, 15.), (16.5, 9.)]);
            }
            Icon::Extension => {
                line(&[(9., 7.), (9., 2.), (15., 2.), (15., 7.)]);
                line(&[
                    (6., 7.),
                    (18., 7.),
                    (18., 13.),
                    (15., 16.),
                    (9., 16.),
                    (6., 13.),
                    (6., 7.),
                ]);
                line(&[(12., 16.), (12., 22.)]);
            }
            Icon::Calendar => {
                let bounds = Rect::from_min_max(point(3., 5.), point(21., 21.));
                painter.rect_stroke(bounds, 2., stroke, egui::StrokeKind::Inside);
                line(&[(8., 2.), (8., 8.)]);
                line(&[(16., 2.), (16., 8.)]);
                line(&[(3., 11.), (21., 11.)]);
                bar(7., 14., 2., 2.);
                bar(11., 14., 2., 2.);
                bar(15., 14., 2., 2.);
            }
            Icon::Language => {
                painter.circle_stroke(point(12., 12.), rect.width() * 0.39, stroke);
                painter.add(Shape::ellipse_stroke(
                    point(12., 12.),
                    Vec2::new(rect.width() * 0.18, rect.height() * 0.39),
                    stroke,
                ));
                line(&[(3., 12.), (21., 12.)]);
            }
            Icon::Heart => {
                line(&[
                    (12., 21.),
                    (4., 13.),
                    (2.5, 10.),
                    (3., 6.),
                    (6., 4.),
                    (9., 4.),
                    (12., 7.),
                    (15., 4.),
                    (18., 4.),
                    (21., 6.),
                    (21.5, 10.),
                    (20., 13.),
                    (12., 21.),
                ]);
            }
            Icon::Gift => {
                line(&[
                    (4., 11.),
                    (4., 21.),
                    (20., 21.),
                    (20., 11.),
                    (4., 11.),
                    (3., 7.),
                    (21., 7.),
                    (20., 11.),
                ]);
                line(&[(12., 7.), (12., 21.)]);
                line(&[
                    (12., 7.),
                    (7., 7.),
                    (5., 5.),
                    (6., 2.),
                    (9., 2.),
                    (12., 7.),
                    (15., 2.),
                    (18., 2.),
                    (19., 5.),
                    (17., 7.),
                    (12., 7.),
                ]);
            }
            Icon::Star => {
                line(&[
                    (12., 2.),
                    (15., 8.6),
                    (22., 9.5),
                    (17., 14.4),
                    (18.4, 21.5),
                    (12., 18.),
                    (5.6, 21.5),
                    (7., 14.4),
                    (2., 9.5),
                    (9., 8.6),
                    (12., 2.),
                ]);
            }
            Icon::Bell => {
                line(&[
                    (3., 18.),
                    (6., 15.),
                    (6., 10.),
                    (7., 6.),
                    (10., 4.),
                    (14., 4.),
                    (17., 6.),
                    (18., 10.),
                    (18., 15.),
                    (21., 18.),
                    (3., 18.),
                ]);
                line(&[(10., 21.), (12., 22.), (14., 21.)]);
                line(&[(12., 2.), (12., 4.)]);
            }
            Icon::Message => {
                line(&[
                    (3., 5.),
                    (21., 5.),
                    (21., 16.),
                    (12., 16.),
                    (6., 21.),
                    (6., 16.),
                    (3., 16.),
                    (3., 5.),
                ]);
                line(&[(7., 9.), (17., 9.)]);
                line(&[(7., 12.), (14., 12.)]);
            }
            Icon::Megaphone => {
                line(&[
                    (3., 9.),
                    (10., 9.),
                    (20., 4.),
                    (20., 20.),
                    (10., 15.),
                    (3., 15.),
                    (3., 9.),
                ]);
                line(&[(6., 15.), (8., 21.), (12., 21.), (10., 15.)]);
            }
            Icon::Bits => {
                line(&[(12., 2.), (21., 15.), (12., 22.), (3., 15.), (12., 2.)]);
                line(&[(3., 15.), (12., 12.), (21., 15.)]);
                line(&[(12., 12.), (12., 22.)]);
            }
            Icon::More => {
                for y in [5., 12., 19.] {
                    painter.circle_filled(point(12., y), rect.width() / 11., color);
                }
            }
            Icon::Share => {
                line(&[
                    (7., 9.),
                    (4., 9.),
                    (4., 22.),
                    (20., 22.),
                    (20., 9.),
                    (17., 9.),
                ]);
                line(&[(12., 15.), (12., 2.)]);
                line(&[(8., 6.), (12., 2.), (16., 6.)]);
            }
            Icon::Back => {
                line(&[(11., 5.), (4., 12.), (11., 19.)]);
                line(&[(4., 12.), (20., 12.)]);
            }
            Icon::SignIn | Icon::SignOut => {
                let x = |x| {
                    if matches!(self, Icon::SignOut) {
                        24. - x
                    } else {
                        x
                    }
                };
                line(&[(x(11.), 3.), (x(21.), 3.), (x(21.), 21.), (x(11.), 21.)]);
                line(&[(x(2.), 12.), (x(15.), 12.)]);
                line(&[(x(11.), 8.), (x(15.), 12.), (x(11.), 16.)]);
            }
            Icon::Search => {
                circle(10., 10., 6.);
                line(&[(14.5, 14.5), (21., 21.)]);
            }
            Icon::Link => {
                line(&[
                    (12.5, 6.5),
                    (16., 3.),
                    (19., 3.),
                    (21., 5.),
                    (21., 8.),
                    (16., 13.),
                    (13., 13.),
                ]);
                line(&[
                    (11.5, 17.5),
                    (8., 21.),
                    (5., 21.),
                    (3., 19.),
                    (3., 16.),
                    (8., 11.),
                    (11., 11.),
                ]);
                line(&[(9., 15.), (15., 9.)]);
            }
            Icon::Telegram => {
                fill(&[
                    (2., 10.),
                    (22., 3.),
                    (18., 21.),
                    (11., 15.),
                    (8., 18.),
                    (7., 13.),
                ]);
                painter.line_segment(
                    [point(9., 13.), point(18., 7.)],
                    Stroke::new(1.2_f32, Color32::from_rgb(24, 24, 27)),
                );
            }
            Icon::Discord => {
                line(&[
                    (7., 5.),
                    (4., 7.),
                    (2., 16.),
                    (7., 19.),
                    (9., 16.),
                    (15., 16.),
                    (17., 19.),
                    (22., 16.),
                    (20., 7.),
                    (17., 5.),
                ]);
                line(&[(7., 7.), (12., 6.), (17., 7.)]);
                painter.circle_filled(point(9., 12.), rect.width() * 0.07, color);
                painter.circle_filled(point(15., 12.), rect.width() * 0.07, color);
            }
            Icon::Donation => {
                line(&[
                    (4., 21.),
                    (4., 4.),
                    (15., 4.),
                    (20., 8.),
                    (20., 14.),
                    (15., 18.),
                    (8., 18.),
                    (4., 21.),
                ]);
                line(&[
                    (9., 8.),
                    (9., 14.),
                    (14., 14.),
                    (16., 11.),
                    (14., 8.),
                    (9., 8.),
                ]);
            }
            Icon::YouTube => {
                painter.rect_stroke(
                    Rect::from_min_max(point(2., 5.), point(22., 19.)),
                    3.,
                    stroke,
                    egui::StrokeKind::Inside,
                );
                fill(&[(10., 8.), (16., 12.), (10., 16.)]);
            }
            Icon::Instagram => {
                painter.rect_stroke(
                    Rect::from_min_max(point(3., 3.), point(21., 21.)),
                    4.,
                    stroke,
                    egui::StrokeKind::Inside,
                );
                circle(12., 12., 4.);
                painter.circle_filled(point(17., 7.), rect.width() * 0.05, color);
            }
            Icon::TikTok => {
                line(&[(13., 17.), (13., 4.), (15., 4.), (16., 7.), (20., 9.)]);
                circle(9.5, 17., 3.5);
            }
            Icon::X => {
                line(&[(4., 3.), (8., 3.), (20., 21.), (16., 21.), (4., 3.)]);
                line(&[(20., 3.), (13.5, 10.)]);
                line(&[(4., 21.), (10.5, 14.)]);
            }
            Icon::Play => fill(&[(6., 3.), (21., 12.), (6., 21.)]),
            Icon::Pause => {
                bar(5., 3., 5., 18.);
                bar(14., 3., 5., 18.);
            }
            Icon::Stop => bar(5., 5., 14., 14.),
            Icon::Volume | Icon::Muted => {
                fill(&[
                    (2., 9.),
                    (6., 9.),
                    (12., 4.),
                    (12., 20.),
                    (6., 15.),
                    (2., 15.),
                ]);
                if matches!(self, Icon::Volume) {
                    line(&[(15., 8.), (17., 10.), (17., 14.), (15., 16.)]);
                    line(&[(18., 4.), (21., 8.), (22., 12.), (21., 16.), (18., 20.)]);
                } else {
                    line(&[(15., 9.), (21., 15.)]);
                    line(&[(21., 9.), (15., 15.)]);
                }
            }
            Icon::Settings => {
                let pts: Vec<_> = (0..=32)
                    .map(|k| {
                        let a = k as f32 * std::f32::consts::TAU / 32.;
                        let r = if k % 4 == 1 || k % 4 == 2 { 9.2 } else { 7.2 };
                        point(12. + r * a.cos(), 12. + r * a.sin())
                    })
                    .collect();
                painter.add(Shape::line(pts, stroke));
                circle(12., 12., 2.8);
            }
            Icon::PictureInPicture => {
                line(&[(2., 5.), (22., 5.), (22., 19.), (2., 19.), (2., 5.)]);
                bar(12., 11., 7., 5.);
            }
            Icon::ReturnToPlayer => {
                line(&[(11., 5.), (3., 5.), (3., 21.), (19., 21.), (19., 13.)]);
                line(&[(10., 14.), (21., 3.)]);
                line(&[(14., 3.), (21., 3.), (21., 10.)]);
            }
            Icon::Multistream => {
                for (x, y) in [(3., 4.), (13., 4.), (3., 13.), (13., 13.)] {
                    line(&[(x, y), (x + 8., y), (x + 8., y + 7.), (x, y + 7.), (x, y)]);
                }
            }
            Icon::Clip => {
                line(&[(3., 10.), (21., 10.), (21., 20.), (3., 20.), (3., 10.)]);
                line(&[(3., 10.), (2., 6.), (20., 2.), (21., 6.), (3., 10.)]);
                line(&[(8., 5.), (10., 8.)]);
                line(&[(14., 4.), (16., 7.)]);
                fill(&[(10., 12.), (15., 15.), (10., 18.)]);
            }
            Icon::Theater => {
                line(&[(2., 5.), (22., 5.), (22., 19.), (2., 19.), (2., 5.)]);
                bar(16., 6., 1.4, 12.);
            }
            Icon::Fullscreen | Icon::ExitFullscreen => {
                for (sx, sy) in [(-1., -1.), (1., -1.), (-1., 1.), (1., 1.)] {
                    let (a, b) = if matches!(self, Icon::Fullscreen) {
                        (9., 3.)
                    } else {
                        (3., 9.)
                    };
                    line(&[
                        (12. + b * sx, 12. + a * sy),
                        (12. + a * sx, 12. + a * sy),
                        (12. + a * sx, 12. + b * sy),
                    ]);
                }
            }
            Icon::FeaturedGrid => {
                line(&[(3., 4.), (13., 4.), (13., 20.), (3., 20.), (3., 4.)]);
                line(&[(16., 4.), (21., 4.), (21., 11.), (16., 11.), (16., 4.)]);
                line(&[(16., 14.), (21., 14.), (21., 20.), (16., 20.), (16., 14.)]);
            }
            Icon::Channel => {
                line(&[(3., 4.), (21., 4.), (21., 19.), (3., 19.), (3., 4.)]);
                fill(&[(9., 7.), (16., 11.5), (9., 16.)]);
            }
            Icon::Chat => {
                line(&[
                    (3., 4.),
                    (21., 4.),
                    (21., 15.),
                    (17., 19.),
                    (12., 19.),
                    (7., 23.),
                    (7., 19.),
                    (3., 19.),
                    (3., 4.),
                ]);
                bar(8., 8., 2., 5.);
                bar(14., 8., 2., 5.);
            }
            Icon::Close => {
                line(&[(6., 6.), (18., 18.)]);
                line(&[(18., 6.), (6., 18.)]);
            }
            Icon::Live => {
                painter.circle_filled(point(12., 12.), rect.width() * 0.16, color);
                line(&[(7., 6.), (4., 9.), (4., 15.), (7., 18.)]);
                line(&[(17., 6.), (20., 9.), (20., 15.), (17., 18.)]);
            }
            Icon::User => {
                circle(12., 8., 3.5);
                line(&[
                    (4., 21.),
                    (5., 17.),
                    (8., 15.),
                    (16., 15.),
                    (19., 17.),
                    (20., 21.),
                ]);
            }
        }
    }
}
pub(super) fn icon_button(
    ui: &mut Ui,
    icon: Icon,
    label: &str,
    enabled: bool,
    selected: bool,
) -> Response {
    icon_control(ui, icon, label, enabled, selected).on_hover_text(label)
}

pub(super) fn icon_control(
    ui: &mut Ui,
    icon: Icon,
    label: &str,
    enabled: bool,
    selected: bool,
) -> Response {
    let (rect, r) = ui.allocate_exact_size(
        Vec2::splat(32.),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
    let color = if !enabled {
        Color32::from_gray(102)
    } else if selected {
        Color32::from_rgb(191, 148, 255)
    } else {
        Color32::from_rgb(239, 239, 241)
    };
    if enabled && (r.hovered() || r.has_focus() || selected) {
        ui.painter()
            .rect_filled(rect, 5., Color32::from_rgb(51, 51, 58));
    }
    icon.paint(
        ui.painter(),
        Rect::from_center_size(rect.center(), Vec2::splat(19.)),
        color,
    );
    r
}

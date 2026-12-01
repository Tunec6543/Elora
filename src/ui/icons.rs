//! Векторные иконки, нарисованные через egui::Painter.
//!
//! Не зависят от шрифтов: встроенный шрифт egui не содержит символов ⌂ ▦ ◷ и т. п.,
//! поэтому они отображались квадратиками. Все иконки рисуются в условной сетке 24x24
//! и масштабируются под нужный размер.

use eframe::egui::{self, Color32, Painter, Rect, Stroke, StrokeKind, vec2};

#[derive(Clone, Copy)]
pub enum Icon {
    Home,
    Spaces,
    Collections,
    Recent,
    Drives,
    Downloads,
    Documents,
    Pictures,
    Settings,
    Plus,
    ArrowLeft,
    ArrowRight,
    ArrowUp,
    Folder,
    File,
}

/// Занимает квадрат `size` x `size` и рисует в нём иконку.
pub fn show(ui: &mut egui::Ui, icon: Icon, size: f32, color: Color32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(size, size), egui::Sense::hover());
    paint(ui.painter(), rect, icon, color);
    response
}

pub fn paint(painter: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let k = rect.width() / 24.0;
    let stroke = Stroke::new(2.0 * k, color);

    // Точка из сетки 24x24 в экранные координаты.
    let p = |x: f32, y: f32| rect.min + vec2(x * k, y * k);

    let line = |a: (f32, f32), b: (f32, f32)| {
        painter.line_segment([p(a.0, a.1), p(b.0, b.1)], stroke);
    };
    let boxed = |x0: f32, y0: f32, x1: f32, y1: f32, radius: f32| {
        painter.rect_stroke(
            Rect::from_min_max(p(x0, y0), p(x1, y1)),
            radius * k,
            stroke,
            StrokeKind::Inside,
        );
    };

    match icon {
        Icon::Home => {
            // Крыша
            line((3.0, 11.0), (12.0, 3.5));
            line((12.0, 3.5), (21.0, 11.0));
            // Стены и пол
            line((5.5, 9.5), (5.5, 20.5));
            line((18.5, 9.5), (18.5, 20.5));
            line((5.5, 20.5), (18.5, 20.5));
            // Дверь
            line((10.0, 20.5), (10.0, 14.5));
            line((10.0, 14.5), (14.0, 14.5));
            line((14.0, 14.5), (14.0, 20.5));
        }
        Icon::Spaces => {
            boxed(3.5, 3.5, 10.5, 10.5, 2.0);
            boxed(13.5, 3.5, 20.5, 10.5, 2.0);
            boxed(3.5, 13.5, 10.5, 20.5, 2.0);
            boxed(13.5, 13.5, 20.5, 20.5, 2.0);
        }
        Icon::Collections => {
            boxed(3.5, 4.0, 20.5, 8.0, 1.5);
            boxed(3.5, 10.0, 20.5, 14.0, 1.5);
            boxed(3.5, 16.0, 20.5, 20.0, 1.5);
        }
        Icon::Recent => {
            painter.circle_stroke(p(12.0, 12.0), 9.0 * k, stroke);
            line((12.0, 6.5), (12.0, 12.0));
            line((12.0, 12.0), (16.0, 14.5));
        }
        Icon::Drives => {
            boxed(3.0, 7.0, 21.0, 17.0, 3.0);
            line((6.5, 13.5), (13.5, 13.5));
            painter.circle_filled(p(17.5, 13.5), 1.3 * k, color);
        }
        Icon::Downloads => {
            // Стрелка вниз
            line((12.0, 4.0), (12.0, 15.0));
            line((7.0, 10.5), (12.0, 15.5));
            line((17.0, 10.5), (12.0, 15.5));
            // Лоток
            line((4.0, 19.5), (20.0, 19.5));
            line((4.0, 16.5), (4.0, 19.5));
            line((20.0, 16.5), (20.0, 19.5));
        }
        Icon::Documents => {
            boxed(5.5, 3.0, 18.5, 21.0, 2.0);
            line((9.0, 9.0), (15.0, 9.0));
            line((9.0, 13.0), (15.0, 13.0));
            line((9.0, 17.0), (13.0, 17.0));
        }
        Icon::Pictures => {
            boxed(3.0, 4.5, 21.0, 19.5, 2.5);
            painter.circle_filled(p(8.0, 9.5), 1.8 * k, color);
            // Горы
            line((4.5, 18.0), (9.5, 13.0));
            line((9.5, 13.0), (13.0, 16.5));
            line((13.0, 16.5), (15.5, 14.0));
            line((15.5, 14.0), (20.0, 18.0));
        }
        Icon::Settings => {
            painter.circle_stroke(p(12.0, 12.0), 3.0 * k, stroke);
            painter.circle_stroke(p(12.0, 12.0), 6.5 * k, stroke);
            // Восемь «зубцов» шестерёнки
            for i in 0..8 {
                let angle = i as f32 * std::f32::consts::FRAC_PI_4;
                let (sin, cos) = angle.sin_cos();
                painter.line_segment(
                    [
                        p(12.0 + 6.5 * cos, 12.0 + 6.5 * sin),
                        p(12.0 + 9.5 * cos, 12.0 + 9.5 * sin),
                    ],
                    stroke,
                );
            }
        }
        Icon::Plus => {
            line((12.0, 5.0), (12.0, 19.0));
            line((5.0, 12.0), (19.0, 12.0));
        }
        Icon::ArrowLeft => {
            line((19.0, 12.0), (5.0, 12.0));
            line((11.0, 6.0), (5.0, 12.0));
            line((11.0, 18.0), (5.0, 12.0));
        }
        Icon::ArrowRight => {
            line((5.0, 12.0), (19.0, 12.0));
            line((13.0, 6.0), (19.0, 12.0));
            line((13.0, 18.0), (19.0, 12.0));
        }
        Icon::ArrowUp => {
            line((12.0, 19.0), (12.0, 5.0));
            line((6.0, 11.0), (12.0, 5.0));
            line((18.0, 11.0), (12.0, 5.0));
        }
        Icon::Folder => {
            // Корпус
            boxed(3.0, 8.0, 21.0, 19.5, 2.5);
            // Язычок
            line((3.0, 8.0), (3.0, 5.5));
            line((3.0, 5.5), (9.0, 5.5));
            line((9.0, 5.5), (11.5, 8.0));
        }
        Icon::File => {
            line((6.0, 3.0), (14.0, 3.0));
            line((14.0, 3.0), (18.0, 7.0));
            line((18.0, 7.0), (18.0, 21.0));
            line((18.0, 21.0), (6.0, 21.0));
            line((6.0, 21.0), (6.0, 3.0));
            // Загнутый угол
            line((14.0, 3.0), (14.0, 7.0));
            line((14.0, 7.0), (18.0, 7.0));
        }
    }
}

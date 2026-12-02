use eframe::egui;

use crate::i18n::{self, Language};
use crate::preferences::Preferences;
use crate::theme::{self, ACCENT_SOFT, CRITICAL, MUTED, TEXT, WARNING};

pub fn show(
    ui: &mut egui::Ui,
    preferences: Preferences,
    settings_notice: Option<&str>,
    recovered_settings: bool,
) -> Option<Preferences> {
    let mut updated = preferences.clone();
    egui::ScrollArea::vertical().show(ui, |ui| {
        theme::surface_frame(egui::Margin::same(20))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(
                    egui::RichText::new(i18n::text(
                        preferences.language,
                        "Settings",
                        "Настройки",
                    ))
                    .size(theme::PAGE_TITLE_SIZE)
                    .strong()
                    .color(TEXT),
                );
                ui.add_space(6.0);
                ui.label(
                    egui::RichText::new(i18n::text(
                        preferences.language,
                        "Customize Elora's behavior and language.",
                        "Настройте язык и параметры Elora.",
                    ))
                    .color(MUTED),
                );

                ui.add_space(20.0);
                ui.label(
                    egui::RichText::new(i18n::text(
                        preferences.language,
                        "Preferences",
                        "Параметры",
                    ))
                    .size(11.0)
                    .strong()
                    .color(MUTED),
                );
                ui.add_space(8.0);

                ui.horizontal(|ui| {
                    ui.label(i18n::text(preferences.language, "Language", "Язык"));
                    egui::ComboBox::from_id_salt("app_language")
                        .selected_text(match updated.language {
                            Language::English => "English",
                            Language::Russian => "Русский",
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut updated.language,
                                Language::English,
                                "English",
                            );
                            ui.selectable_value(
                                &mut updated.language,
                                Language::Russian,
                                "Русский",
                            );
                        });
                });

                ui.checkbox(
                    &mut updated.show_hidden,
                    i18n::text(preferences.language, "Show hidden files", "Показывать скрытые файлы"),
                );

                if let Some(error) = settings_notice {
                    ui.add_space(6.0);
                    let message = if recovered_settings {
                        i18n::text(
                            preferences.language,
                            "Some invalid settings were ignored; defaults were used for those values.",
                            "Некоторые повреждённые настройки проигнорированы; для них использованы значения по умолчанию.",
                        )
                    } else {
                        error
                    };
                    theme::notice(
                        ui,
                        &format!(
                            "{}: {message}",
                            i18n::text(
                                preferences.language,
                                if recovered_settings {
                                    "Settings recovery"
                                } else {
                                    "Settings issue"
                                },
                                if recovered_settings {
                                    "Восстановление настроек"
                                } else {
                                    "Проблема настроек"
                                }
                            )
                        ),
                        if recovered_settings {
                            WARNING
                        } else {
                            CRITICAL
                        },
                    );
                }

                ui.add_space(22.0);
                ui.label(
                    egui::RichText::new(i18n::text(
                        preferences.language,
                        "Keyboard shortcuts",
                        "Сочетания клавиш",
                    ))
                    .size(11.0)
                    .strong()
                    .color(MUTED),
                );
                ui.add_space(10.0);

                shortcut(ui, preferences.language, "Enter", "Open the selected folder or file", "Открыть выбранную папку или файл");
                shortcut(ui, preferences.language, "Backspace / Alt+Left", "Go back", "Назад");
                shortcut(ui, preferences.language, "Alt+Right", "Go forward", "Вперёд");
                shortcut(ui, preferences.language, "Mouse 4", "Go back", "Назад");
                shortcut(ui, preferences.language, "Mouse 5", "Go forward", "Вперёд");
                shortcut(ui, preferences.language, "Shift + +", "Switch to list view", "Переключиться в режим списка");
                shortcut(ui, preferences.language, "Shift + -", "Switch to card view", "Переключиться в режим карточек");
                shortcut(ui, preferences.language, "Alt+Up", "Go to the parent folder", "Перейти в родительскую папку");
                shortcut(ui, preferences.language, "Ctrl+N", "Create a new folder", "Создать папку");
                shortcut(ui, preferences.language, "Ctrl+C", "Copy the selected item", "Копировать выбранный элемент");
                shortcut(ui, preferences.language, "Ctrl+X", "Cut the selected item", "Вырезать выбранный элемент");
                shortcut(ui, preferences.language, "Ctrl+V", "Paste into the current folder", "Вставить в текущую папку");
                shortcut(ui, preferences.language, "F2", "Rename the selected item", "Переименовать выбранный элемент");
                shortcut(ui, preferences.language, "Delete", "Delete the selected item", "Удалить выбранный элемент");
                shortcut(ui, preferences.language, "F5", "Refresh the current folder", "Обновить текущую папку");
                shortcut(ui, preferences.language, "Ctrl+L", "Focus the folder address bar", "Перейти к строке пути");
                shortcut(ui, preferences.language, "Ctrl+F", "Focus folder search", "Перейти к поиску");

                ui.add_space(14.0);
                egui::Frame::new()
                    .fill(ACCENT_SOFT)
                    .corner_radius(theme::CONTROL_RADIUS)
                    .inner_margin(12.0)
                    .show(ui, |ui| {
                        ui.label(
                            egui::RichText::new(i18n::text(
                                preferences.language,
                                "Tip: Click an item to select it, double-click to open it, or right-click for its context menu.",
                                "Совет: щёлкните, чтобы выбрать элемент, дважды — чтобы открыть, или щёлкните правой кнопкой для контекстного меню.",
                            ))
                            .color(TEXT),
                        );
                    });
            });
    });

    (updated != preferences).then_some(updated)
}

fn shortcut(
    ui: &mut egui::Ui,
    language: Language,
    keys: &str,
    english: &'static str,
    russian: &'static str,
) {
    ui.horizontal_wrapped(|ui| {
        let key_width = (ui.available_width() * 0.4).clamp(110.0, 190.0);
        ui.add_sized(
            [key_width, 28.0],
            egui::Label::new(egui::RichText::new(keys).strong().color(TEXT)),
        );
        ui.label(egui::RichText::new(i18n::text(language, english, russian)).color(MUTED));
    });
}

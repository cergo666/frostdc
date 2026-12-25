use crate::{Entry, MainWindow};
use slint::platform::{
    software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
    Platform, WindowAdapter,
};
use slint::{ComponentHandle, ModelRc, PhysicalSize, VecModel};
use std::{fs, rc::Rc};
struct Backend(Rc<MinimalSoftwareWindow>);
impl Platform for Backend {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
}
#[test]
fn desktop_layouts() {
    std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(check_layouts)
        .unwrap()
        .join()
        .unwrap();
}

fn check_layouts() {
    use slint::platform::{PointerEventButton, WindowEvent};
    let capture = std::env::var_os("FROSTDC_UI_CAPTURES").map(std::path::PathBuf::from);

    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Backend(window.clone()))).unwrap();
    let ui = MainWindow::new().unwrap();
    ui.show().unwrap();
    ui.set_dock(true);
    ui.set_online(true);
    ui.set_nick("Александр".into());
    ui.set_network("Хабы 1/2   DHT 12".into());
    ui.set_stats("Общие файлы  450 · 230 GiB".into());
    ui.set_speed("↓ 12 MiB/с   ↑ 1 MiB/с".into());
    ui.set_hub_status("Подключено (NMDC)".into());
    ui.set_hub("hub".into());
    ui.set_detail("43 записи".into());
    ui.set_version("0.1.0".into());
    let user = Entry {
        title: "[FLY] Северный ветер".into(),
        key: "hub".into(),
        mark: "С".into(),
        detail: "Музыка, архивы и фильмы".into(),
        first: "345 GiB".into(),
        second: "RU".into(),
        third: "Россия".into(),
        selected: true,
        progress: 0.65,
        ..Default::default()
    };
    let rows = |n| {
        ModelRc::new(VecModel::from(
            (0..n)
                .map(|i| Entry {
                    tone: i % 5,
                    key: format!("member{i}").into(),
                    role: match i {
                        0 => "op",
                        1 => "bot",
                        _ => "",
                    }
                    .into(),
                    ..user.clone()
                })
                .collect::<Vec<_>>(),
        ))
    };
    ui.set_hubs(ModelRc::from([Entry {
        mark: "".into(),
        ..user.clone()
    }]));
    let names = [
        "[FLY] Северный ветер",
        "Радио",
        "Александр",
        "Mira",
        "Тихий океан",
        "Jupiter",
        "Архивариус",
        "[RU] Polaris",
        "Анна",
        "Zeta",
        "Клён",
        "Nikita",
        "Lumen",
        "Vega",
        "Игрок",
        "Luna",
        "Орбита",
        "Сокол",
        "Fox",
        "Нева",
        "Kira",
        "Маяк",
    ];
    ui.set_users(ModelRc::new(VecModel::from(
        names
            .iter()
            .enumerate()
            .map(|(i, name)| Entry {
                title: (*name).into(),
                key: format!("member{i}").into(),
                role: match i {
                    0 => "op",
                    1 => "bot",
                    _ => "",
                }
                .into(),
                favorite: i == 4,
                third: "".into(),
                mark: name
                    .split(']')
                    .next_back()
                    .unwrap()
                    .trim()
                    .chars()
                    .next()
                    .unwrap()
                    .to_string()
                    .into(),
                tone: (i % 5) as i32,
                first: format!("{} GiB", 345 + i * 27).into(),
                ..user.clone()
            })
            .collect::<Vec<_>>(),
    )));
    ui.set_activity(ModelRc::from([Entry {
        title: "Archive.zip".into(),
        first: "Mira".into(),
        second: "12 MiB/с".into(),
        ..user.clone()
    }]));
    ui.set_messages(ModelRc::new(VecModel::from(
        [
            (
                "Северный ветер",
                "Добро пожаловать на хаб! Перед началом работы ознакомьтесь с правилами.",
            ),
            (
                "Mira",
                "Привет! Кто-нибудь уже скачал архив с фотографиями?",
            ),
            (
                "Анна",
                "Я скачала. Добавила ещё несколько снимков в общую папку.",
            ),
            ("Александр", "Спасибо! В каком каталоге их искать?"),
            ("Анна", "В разделе «Поездки», папка «Северное сияние»."),
            ("Mira", "Александр, у меня тоже есть копия."),
            ("Александр", "Нашёл, спасибо!"),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, (author, msg))| Entry {
            title: msg.into(),
            detail: author.into(),
            first: format!("14:3{i}").into(),
            mark: author.chars().next().unwrap().to_string().into(),
            tone: match author {
                "Mira" => 3,
                "Анна" => 4,
                "Александр" => 2,
                _ => 0,
            },
            selected: i == 5,
            ..Default::default()
        })
        .collect::<Vec<_>>(),
    )));
    ui.set_targets(ModelRc::from(["Все хабы".into()]));
    ui.set_search_hub("Все хабы".into());
    ui.set_lists(ModelRc::from(["Архивы".into()]));
    ui.set_list_name("Архивы".into());
    if let Some(path) = &capture {
        fs::create_dir_all(path).unwrap();
    }
    for dark in [false, true] {
        ui.set_dark(dark);
        for (w, h) in [(955, 580), (1220, 770), (1920, 1080)] {
            window.set_size(PhysicalSize::new(w, h));
            for i in 0..18 {
                let page = match i {
                    0..=3 => i,
                    4..=7 => 4,
                    8 => 5,
                    _ => 6,
                };
                ui.set_page(page);
                ui.set_section((i - 9).max(0));
                ui.set_transfers_page((i - 4).max(0));
                ui.set_rows(if page == 3 || page == 5 {
                    ModelRc::new(VecModel::from(vec![
                        Entry {
                            mark: "Скачать".into(),
                            ..user.clone()
                        };
                        12
                    ]))
                } else {
                    rows(if page == 6 { 2 } else { 12 })
                });
                slint::platform::update_timers_and_animations();
                let pic = ui.window().take_snapshot().unwrap();
                assert_eq!((pic.width(), pic.height()), (w, h));
                assert!(pic
                    .as_bytes()
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .any(|p| p[0] != p[2]));
                if let Some(path) = &capture {
                    fs::write(
                        path.join(format!("{}-{w}-{i}.raw", dark as u8)),
                        pic.as_bytes(),
                    )
                    .unwrap();
                }
                if i == 2 {
                    let click = |x, y, button| {
                        let position = slint::LogicalPosition::new(x, y);
                        ui.window()
                            .dispatch_event(WindowEvent::PointerMoved { position });
                        ui.window()
                            .dispatch_event(WindowEvent::PointerPressed { position, button });
                        ui.window()
                            .dispatch_event(WindowEvent::PointerReleased { position, button });
                    };
                    click(w as f32 - 200., 280., PointerEventButton::Right);
                    assert!(ui.get_menu_open(), "right-click at width {w}");
                    let menu = ui.window().take_snapshot().unwrap();
                    if let Some(path) = &capture {
                        fs::write(
                            path.join(format!("{}-{w}-menu.raw", dark as u8)),
                            menu.as_bytes(),
                        )
                        .unwrap();
                    }
                    let action = Rc::new(std::cell::RefCell::new(String::new()));
                    let received = action.clone();
                    ui.on_action(move |cmd, _| *received.borrow_mut() = cmd.to_string());
                    let menu_top = 280f32.min(h as f32 - 576f32.min(h as f32 - 12.) - 6.);
                    for (index, expected) in
                        ["pm", "get-list", "browse-list"].into_iter().enumerate()
                    {
                        if index != 0 {
                            click(w as f32 - 200., 280., PointerEventButton::Right);
                            assert!(ui.get_menu_open());
                        }
                        click(
                            w as f32 - 180.,
                            menu_top + 70. + 34. * index as f32,
                            PointerEventButton::Left,
                        );
                        assert_eq!(&*action.borrow(), expected);
                        assert!(!ui.get_menu_open());
                    }
                }
            }
        }
    }
}

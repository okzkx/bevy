use super::*;
use bevy::input::ButtonInput;

/// 鼠标右拖 = 视线右转，且相机位置钉住不动（环视非环绕）。
#[test]
fn look_mouse_right_turns_view_and_keeps_position() {
    let mut orbit = CameraOrbit {
        target: Vec3::ZERO,
        yaw: 0.0,
        pitch: 0.0,
        radius: 4.0,
    };
    let position = orbit.target + orbit.offset();
    look_rotate(&mut orbit, Vec2::new(1.5, 0.0));
    assert!((orbit.target + orbit.offset() - position).length() < 1e-4);
    let forward = (orbit.target - position).normalize();
    assert!(forward.x > 0.9, "右拖后视线应转向 +X，实际 {forward:?}");
}

/// 下拖使视线向下俯。
#[test]
fn look_mouse_down_pitches_view_down() {
    let mut orbit = CameraOrbit {
        target: Vec3::ZERO,
        yaw: 0.0,
        pitch: 0.0,
        radius: 4.0,
    };
    look_rotate(&mut orbit, Vec2::new(0.0, 0.5));
    let position = orbit.target + orbit.offset();
    let forward = (orbit.target - position).normalize();
    assert!(forward.y < 0.0, "下拖后视线应朝下，实际 {forward:?}");
}

/// 漫游轴向：W = 视线前进、D = 视线右侧、E/Q = 世界升/降。
#[test]
fn fly_axes_follow_view_and_world_up() {
    let mut keys = ButtonInput::<KeyCode>::default();
    keys.press(KeyCode::KeyW);
    assert_eq!(fly_vector(Vec3::NEG_Z, &keys), Vec3::NEG_Z);
    keys.reset_all();
    keys.press(KeyCode::KeyD);
    assert_eq!(fly_vector(Vec3::NEG_Z, &keys), Vec3::X);
    keys.reset_all();
    keys.press(KeyCode::KeyE);
    assert_eq!(fly_vector(Vec3::NEG_Z, &keys), Vec3::Y);
    keys.reset_all();
    keys.press(KeyCode::KeyQ);
    assert_eq!(fly_vector(Vec3::NEG_Z, &keys), Vec3::NEG_Y);
}

/// 本地按下优先抢占 Remote 会话，且 Remote 失权后不再产生位移。
#[test]
fn drag_session_local_preempts_remote_and_resets_cleanly() {
    let mut session = DragSession::default();
    let mut mouse = ButtonInput::<MouseButton>::default();
    let mut remote = RemoteFrameInput::default();
    remote.just_pressed[0] = true;
    remote.held[0] = true;
    remote.motion = Vec2::new(20.0, 0.0);

    let remote_ctx = FramePointerContext {
        mouse: &mouse,
        remote: &remote,
        focused: true,
        over_ui: false,
        allow_remote: true,
        local_motion: Vec2::ZERO,
    };
    session.track(&remote_ctx, MouseButton::Left, true);
    assert_eq!(
        session.drag_delta(&remote_ctx, MouseButton::Left),
        Some(Vec2::new(20.0, 0.0))
    );

    // 本地按下左键（非 Remote 边沿）立即抢占会话。
    remote.just_pressed[0] = false;
    mouse.press(MouseButton::Left);
    let local_ctx = FramePointerContext {
        mouse: &mouse,
        remote: &remote,
        focused: true,
        over_ui: false,
        allow_remote: false,
        local_motion: Vec2::new(5.0, -3.0),
    };
    session.track(&local_ctx, MouseButton::Left, true);
    assert!(session.is_local());
    assert_eq!(
        session.drag_delta(&local_ctx, MouseButton::Left),
        Some(Vec2::new(5.0, -3.0))
    );

    session.reset();
    assert!(!session.is_active());
}

/// 窗口未聚焦时本地鼠标按下不得启动本地拖拽，但 Remote 虚拟拖拽仍可正常工作。
#[test]
fn drag_session_gates_local_press_on_window_focus() {
    let mut session = DragSession::default();
    let mut mouse = ButtonInput::<MouseButton>::default();
    let remote = RemoteFrameInput::default();
    mouse.press(MouseButton::Left);

    let unfocused_ctx = FramePointerContext {
        mouse: &mouse,
        remote: &remote,
        focused: false,
        over_ui: false,
        allow_remote: true,
        local_motion: Vec2::new(10.0, 0.0),
    };
    session.track(&unfocused_ctx, MouseButton::Left, true);
    assert!(!session.is_active(), "未聚焦窗口不得发起本地拖拽");
}

/// 构建最小交互测试 App（主窗 + 透视相机 + 方向光 + 相机与日光控制系统）。
fn test_interaction_app() -> App {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .add_message::<WindowFocused>()
        .init_resource::<ButtonInput<MouseButton>>()
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<AccumulatedMouseMotion>()
        .init_resource::<AccumulatedMouseScroll>()
        .init_resource::<MouseScrollPixelsPerLine>()
        .add_plugins((
            AshCameraControlPlugin,
            super::super::light_control::AshLightControlPlugin,
        ));

    let mut window = Window {
        focused: true,
        ..default()
    };
    window.resolution.set(1280.0, 720.0);
    app.world_mut().spawn((window, PrimaryWindow));

    let orbit = CameraOrbit {
        target: Vec3::ZERO,
        yaw: 0.0,
        pitch: 0.0,
        radius: 10.0,
    };
    let mut cam_tf = Transform::IDENTITY;
    orbit.write_transform(&mut cam_tf);
    app.world_mut().spawn((
        Camera::default(),
        Projection::Perspective(PerspectiveProjection {
            fov: std::f32::consts::FRAC_PI_2,
            ..default()
        }),
        orbit,
        cam_tf,
        GlobalTransform::from(cam_tf),
    ));

    let sun = super::super::light_control::SunOrbit {
        azimuth: 0.2,
        elevation: 0.6,
    };
    let mut sun_tf = Transform::IDENTITY;
    super::super::light_control::apply_sun_rotation(&sun, &mut sun_tf);
    app.world_mut()
        .spawn((bevy::light::DirectionalLight::default(), sun, sun_tf));
    app
}

/// Shift+中键平移只改 target 且锁死归属（中途松 Shift 不抢给日光）；裸中键只转太阳。
#[test]
fn shift_mmb_pans_target_only_and_isolates_sun_middle_drag() {
    let mut app = test_interaction_app();
    app.update();

    // 按下 Shift + 中键并拖动
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::ShiftLeft);
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Middle);
    app.world_mut()
        .resource_mut::<AccumulatedMouseMotion>()
        .delta = Vec2::new(100.0, 0.0);
    app.update();

    // 拖拽途中松开 Shift，仍应继续平移，不应把中键转交给日光
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .release(KeyCode::ShiftLeft);
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .clear_just_pressed(MouseButton::Middle);
    app.world_mut()
        .resource_mut::<AccumulatedMouseMotion>()
        .delta = Vec2::new(50.0, 0.0);
    app.update();

    let (orbit, sun) = {
        let w = app.world_mut();
        let orbit = *w.query::<&CameraOrbit>().single(w).unwrap();
        let sun = *w
            .query::<&super::super::light_control::SunOrbit>()
            .single(w)
            .unwrap();
        (orbit, sun)
    };
    assert!(orbit.target.x < -1.0, "Shift+MMB 右拖应使 target 沿 -X 平移: {:?}", orbit.target);
    assert_eq!(orbit.yaw, 0.0);
    assert_eq!(orbit.pitch, 0.0);
    assert_eq!(orbit.radius, 10.0);
    assert!(
        (sun.azimuth - 0.2).abs() < 1e-5 && (sun.elevation - 0.6).abs() < 1e-5,
        "Shift+MMB 平移期间日光不得被拖动: {sun:?}"
    );

    // 松开中键后，再裸按中键拖拽应只转太阳不动相机 target
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .release(MouseButton::Middle);
    app.world_mut()
        .resource_mut::<AccumulatedMouseMotion>()
        .delta = Vec2::ZERO;
    app.update();

    let target_before_sun = orbit.target;
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Middle);
    app.world_mut()
        .resource_mut::<AccumulatedMouseMotion>()
        .delta = Vec2::new(120.0, 0.0);
    app.update();

    let (orbit2, sun2) = {
        let w = app.world_mut();
        let orbit = *w.query::<&CameraOrbit>().single(w).unwrap();
        let sun = *w
            .query::<&super::super::light_control::SunOrbit>()
            .single(w)
            .unwrap();
        (orbit, sun)
    };
    assert_eq!(orbit2.target, target_before_sun);
    assert!(
        (sun2.azimuth - 0.2).abs() > 1e-2,
        "裸中键拖动应旋转太阳: {sun2:?}"
    );
}

/// 失焦后清空拖拽会话，回窗首帧即使按钮仍标记 pressed 也不再旋转相机。
#[test]
fn window_focus_lost_resets_drag_sessions() {
    let mut app = test_interaction_app();
    app.update();

    let win_entity = app
        .world_mut()
        .query_filtered::<Entity, With<PrimaryWindow>>()
        .single(app.world())
        .unwrap();

    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Left);
    app.world_mut()
        .resource_mut::<AccumulatedMouseMotion>()
        .delta = Vec2::new(100.0, 0.0);
    app.update();
    let yaw_after_drag = app
        .world_mut()
        .query::<&CameraOrbit>()
        .single(app.world())
        .unwrap()
        .yaw;
    assert!(yaw_after_drag.abs() > 0.1);

    // 发送失焦事件（模拟鼠标未收到配对 release）
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .clear_just_pressed(MouseButton::Left);
    app.world_mut()
        .write_message(WindowFocused {
            window: win_entity,
            focused: false,
        });
    app.world_mut()
        .resource_mut::<AccumulatedMouseMotion>()
        .delta = Vec2::new(200.0, 0.0);
    app.update();

    // 下一帧焦点恢复但未重新按下：不应继续旋转
    app.world_mut()
        .resource_mut::<AccumulatedMouseMotion>()
        .delta = Vec2::new(200.0, 0.0);
    app.update();

    let yaw_after_refocus = app
        .world_mut()
        .query::<&CameraOrbit>()
        .single(app.world())
        .unwrap()
        .yaw;
    assert_eq!(yaw_after_refocus, yaw_after_drag);
}

/// 键鼠优先于 Remote：本地活跃期间 Remote 虚拟拖拽被压制；空闲过冷却后 Remote 恢复驱动。
#[test]
fn local_activity_suppresses_remote_drag_until_cooldown_expires() {
    let mut app = test_interaction_app();
    app.world_mut()
        .resource_mut::<CameraMotionSettings>()
        .local_hold_secs = 0.0;
    app.update();

    // 1. 本地空闲时：Remote 虚拟左键拖拽生效
    {
        let mut feed = app.world_mut().resource_mut::<RemoteMouseFeed>();
        feed.record_move(bevy::math::DVec2::new(200.0, 200.0));
        feed.record_button(MouseButton::Left, true);
        feed.record_move(bevy::math::DVec2::new(320.0, 200.0));
    }
    app.update();
    let yaw_remote = app
        .world_mut()
        .query::<&CameraOrbit>()
        .single(app.world())
        .unwrap()
        .yaw;
    assert!(yaw_remote.abs() > 0.1, "空闲时 Remote 虚拟左键拖拽应转动相机");

    // 2. 触发本地硬件移动 + 设冷却窗 2s：Remote 增量应被压制
    app.world_mut()
        .resource_mut::<CameraMotionSettings>()
        .local_hold_secs = 2.0;
    app.world_mut()
        .resource_mut::<AccumulatedMouseMotion>()
        .delta = Vec2::new(10.0, 0.0);
    {
        let mut feed = app.world_mut().resource_mut::<RemoteMouseFeed>();
        feed.record_move(bevy::math::DVec2::new(520.0, 200.0));
    }
    app.update();
    let yaw_blocked = app
        .world_mut()
        .query::<&CameraOrbit>()
        .single(app.world())
        .unwrap()
        .yaw;
    assert_eq!(yaw_blocked, yaw_remote, "本地活跃期间 Remote 拖拽应被压制");
}

/// 失焦时同步复位 `ButtonInput<MouseButton>` 与 `RemoteMouseFeed::held`，回窗后 Remote 不会因脱同步被永久锁死。
#[test]
fn focus_loss_clears_remote_held_and_button_input_without_locking_remote() {
    let mut app = test_interaction_app();
    app.world_mut()
        .resource_mut::<CameraMotionSettings>()
        .local_hold_secs = 0.0;
    app.update();

    let win_entity = app
        .world_mut()
        .query_filtered::<Entity, With<PrimaryWindow>>()
        .single(app.world())
        .unwrap();

    // 1. Remote 虚拟按下左键（模拟 remote/edit/mouse 同时写 WindowEvent → ButtonInput 与 RemoteMouseFeed）
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Left);
    {
        let mut feed = app.world_mut().resource_mut::<RemoteMouseFeed>();
        feed.record_move(bevy::math::DVec2::new(200.0, 200.0));
        feed.record_button(MouseButton::Left, true);
        feed.record_move(bevy::math::DVec2::new(260.0, 200.0));
    }
    app.update();
    let yaw_after_first_remote = app
        .world_mut()
        .query::<&CameraOrbit>()
        .single(app.world())
        .unwrap()
        .yaw;
    assert!(yaw_after_first_remote.abs() > 0.05);

    // 2. 失焦事件（Remote 尚未发 release）
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .clear_just_pressed(MouseButton::Left);
    app.world_mut().write_message(WindowFocused {
        window: win_entity,
        focused: false,
    });
    app.update();

    // 3. 回窗：ButtonInput 不应残留按住态，仲裁器不应被永久锁定为 Local
    app.update();
    assert!(
        !app.world()
            .resource::<ButtonInput<MouseButton>>()
            .pressed(MouseButton::Left),
        "失焦同步复位后 ButtonInput 不得残留左键按住态"
    );
    assert!(
        app.world()
            .resource::<CameraInputArbiter>()
            .allow_remote_this_frame,
        "回窗后不得永久锁死 Remote"
    );

    // 4. Remote 发起新一轮虚拟拖拽应立即生效
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Left);
    {
        let mut feed = app.world_mut().resource_mut::<RemoteMouseFeed>();
        feed.record_button(MouseButton::Left, true);
        feed.record_move(bevy::math::DVec2::new(380.0, 200.0));
    }
    app.update();
    let yaw_after_second_remote = app
        .world_mut()
        .query::<&CameraOrbit>()
        .single(app.world())
        .unwrap()
        .yaw;
    assert!(
        (yaw_after_second_remote - yaw_after_first_remote).abs() > 0.1,
        "回窗后 Remote 拖拽应恢复正常，实际 {yaw_after_first_remote} -> {yaw_after_second_remote}"
    );
}

/// 左键短按（位移 ≤ 4 逻辑像素）在松手时派发一次场景拾取且不旋转相机；
/// 位移超过阈值则正常拖拽相机，松手绝不误触发点选；点在 UI 上也不触发点选。
#[test]
fn left_click_vs_drag_separation_and_ui_gate() {
    let mut app = test_interaction_app();
    app.world_mut()
        .resource_mut::<CameraMotionSettings>()
        .local_hold_secs = 0.0;
    app.update();

    // 1. Remote 虚拟左键短按（3px 微抖 ≤ 4px 阈值）：不转相机，松手后应产出一次 PendingScenePick
    {
        let mut feed = app.world_mut().resource_mut::<RemoteMouseFeed>();
        feed.record_move(bevy::math::DVec2::new(640.0, 360.0));
        feed.record_button(MouseButton::Left, true);
    }
    app.update();
    {
        let mut feed = app.world_mut().resource_mut::<RemoteMouseFeed>();
        feed.record_move(bevy::math::DVec2::new(642.0, 361.0));
    }
    app.update();
    let yaw_during_short_press = app
        .world_mut()
        .query::<&CameraOrbit>()
        .single(app.world())
        .unwrap()
        .yaw;
    assert_eq!(yaw_during_short_press, 0.0, "阈值内微抖不应转动相机");
    assert!(app.world().resource::<PendingScenePick>().peek().is_none());

    {
        let mut feed = app.world_mut().resource_mut::<RemoteMouseFeed>();
        feed.record_button(MouseButton::Left, false);
    }
    app.update();
    let pick = app
        .world_mut()
        .resource_mut::<PendingScenePick>()
        .take()
        .expect("短按松手必须派发场景点选请求");
    assert!((pick.screen_pos_logical - Vec2::new(642.0, 361.0)).length() < 0.1);

    // 2. 左键拖拽 40px（> 4px 阈值）：相机正常转动，松手绝不误触发拾取
    {
        let mut feed = app.world_mut().resource_mut::<RemoteMouseFeed>();
        feed.record_button(MouseButton::Left, true);
        feed.record_move(bevy::math::DVec2::new(682.0, 361.0));
    }
    app.update();
    let yaw_after_drag = app
        .world_mut()
        .query::<&CameraOrbit>()
        .single(app.world())
        .unwrap()
        .yaw;
    assert!(yaw_after_drag.abs() > 0.02, "超过阈值应正常拖拽相机");
    {
        let mut feed = app.world_mut().resource_mut::<RemoteMouseFeed>();
        feed.record_button(MouseButton::Left, false);
    }
    app.update();
    assert!(
        app.world().resource::<PendingScenePick>().peek().is_none(),
        "拖拽松手绝不得误触发点选"
    );

    // 3. 在 UI 面板上左键点击：绝不穿透触发场景点选
    app.world_mut().resource_mut::<PointerCapture>().over_ui = true;
    {
        let mut feed = app.world_mut().resource_mut::<RemoteMouseFeed>();
        feed.record_button(MouseButton::Left, true);
    }
    app.update();
    {
        let mut feed = app.world_mut().resource_mut::<RemoteMouseFeed>();
        feed.record_button(MouseButton::Left, false);
    }
    app.update();
    assert!(
        app.world().resource::<PendingScenePick>().peek().is_none(),
        "点击 UI 面板绝不得穿透点选场景"
    );
}

/// Esc 在界面未占用键盘时清空当前选中，占用键盘时不误清。
#[test]
fn escape_clears_selection_unless_ui_wants_keyboard() {
    let mut app = test_interaction_app();
    let target = app.world_mut().spawn_empty().id();
    app.world_mut()
        .resource_mut::<SelectedEntity>()
        .select_entity(target, None, SelectionSource::ViewportPick);
    app.update();

    // UI 占用键盘时按 Esc 不清选中
    app.world_mut().resource_mut::<PointerCapture>().wants_keyboard = true;
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::Escape);
    app.update();
    assert_eq!(app.world().resource::<SelectedEntity>().entity(), Some(target));

    // 释放再按且 UI 不占键盘：应清空选中
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .release(KeyCode::Escape);
    app.world_mut().resource_mut::<PointerCapture>().wants_keyboard = false;
    app.update();
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::Escape);
    app.update();
    assert!(
        app.world().resource::<SelectedEntity>().is_empty(),
        "Esc 应清空当前选中"
    );
}

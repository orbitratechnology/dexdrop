//! iOS's live scanner: a full-screen view controller showing the back
//! camera (`AVCaptureSession`, `AVCaptureVideoPreviewLayer`), a line of help
//! and Cancel, presented over the app's front controller. AVFoundation finds
//! the QR codes (`AVCaptureMetadataOutput`) and calls the controller on the
//! main queue; each code goes to the thread that called
//! [`Backend::scan`], which decides whether it is wanted (an invitation) and
//! then closes the scanner. The camera's usage description comes from this
//! crate's `Cargo.toml` (and the app's `nsh.json`).

use std::sync::{Arc, Mutex, OnceLock, mpsc};

use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject, Bool, NSObjectProtocol, ProtocolObject},
    sel,
};
use objc2_av_foundation::{
    AVAuthorizationStatus, AVCaptureConnection, AVCaptureDevice, AVCaptureDeviceInput,
    AVCaptureMetadataOutput, AVCaptureMetadataOutputObjectsDelegate, AVCaptureSession,
    AVCaptureVideoPreviewLayer, AVLayerVideoGravityResizeAspectFill, AVMediaTypeVideo,
    AVMetadataMachineReadableCodeObject, AVMetadataObject, AVMetadataObjectTypeQRCode,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSString};
use objc2_ui_kit::{
    UIButton, UIButtonType, UIColor, UIControlEvents, UIControlState, UIFont, UILabel,
    UIModalPresentationStyle, UIViewController,
};

use crate::{Backend, ScanError};

/// An Objective-C object handed to a queue that only messages it there.
struct Handed<T>(T);

// SAFETY: each object inside is messaged only where AVFoundation and UIKit
// allow (the session from a background queue, UIKit on the main queue).
unsafe impl<T> Send for Handed<T> {}

/// What the scanner tells the scanning thread.
enum Event {
    /// A QR code's text.
    Code(String),
    /// The user cancelled, or the scanner went away.
    Closed,
}

struct Ivars {
    session: Retained<AVCaptureSession>,
    preview: Retained<AVCaptureVideoPreviewLayer>,
    help: Retained<UILabel>,
    cancel: Retained<UIButton>,
    events: Mutex<Option<mpsc::Sender<Event>>>,
}

define_class!(
    // SAFETY: UIViewController may be subclassed; the methods below take
    // the arguments UIKit and AVFoundation pass them, on the main thread.
    #[unsafe(super(UIViewController))]
    #[thread_kind = MainThreadOnly]
    #[name = "DexDropScanner"]
    #[ivars = Ivars]
    struct Scanner;

    impl Scanner {
        #[unsafe(method(viewDidLayoutSubviews))]
        fn view_did_layout_subviews(&self) {
            let _: () = unsafe { msg_send![super(self), viewDidLayoutSubviews] };
            self.lay_out();
        }

        #[unsafe(method(cancelScan:))]
        fn cancel_scan(&self, _sender: &AnyObject) {
            self.send(Event::Closed);
            self.close();
        }
    }

    unsafe impl NSObjectProtocol for Scanner {}

    unsafe impl AVCaptureMetadataOutputObjectsDelegate for Scanner {
        #[unsafe(method(captureOutput:didOutputMetadataObjects:fromConnection:))]
        fn did_output(
            &self,
            _output: &AVCaptureMetadataOutput,
            objects: &NSArray<AVMetadataObject>,
            _connection: &AVCaptureConnection,
        ) {
            for object in objects.iter() {
                let Some(code) = object.downcast_ref::<AVMetadataMachineReadableCodeObject>()
                else {
                    continue;
                };
                // SAFETY: a code object AVFoundation passes.
                if let Some(text) = unsafe { code.stringValue() } {
                    self.send(Event::Code(text.to_string()));
                }
            }
        }
    }
);

impl Scanner {
    fn new(
        mtm: MainThreadMarker,
        session: Retained<AVCaptureSession>,
        events: mpsc::Sender<Event>,
    ) -> Retained<Self> {
        // SAFETY: a layer for this session.
        let preview = unsafe { AVCaptureVideoPreviewLayer::layerWithSession(&session) };
        if let Some(fill) = unsafe { AVLayerVideoGravityResizeAspectFill } {
            // SAFETY: a valid gravity on a new layer.
            unsafe { preview.setVideoGravity(fill) };
        }
        let help = UILabel::new(mtm);
        help.setText(Some(&NSString::from_str(
            "Point the camera at the QR code on the other device",
        )));
        help.setNumberOfLines(0);
        // SAFETY: a color and a font set on a new label.
        unsafe {
            help.setTextColor(Some(&UIColor::whiteColor()));
            help.setFont(Some(&UIFont::boldSystemFontOfSize(17.0)));
        }
        help.setTextAlignment(objc2_ui_kit::NSTextAlignment::Center);
        let cancel = UIButton::buttonWithType(UIButtonType::System, mtm);
        cancel.setTitle_forState(Some(&NSString::from_str("Cancel")), UIControlState::Normal);
        cancel.setTitleColor_forState(Some(&UIColor::whiteColor()), UIControlState::Normal);
        let this = Self::alloc(mtm).set_ivars(Ivars {
            session,
            preview,
            help,
            cancel,
            events: Mutex::new(Some(events)),
        });
        // SAFETY: UIViewController's designated initializer with no nib.
        let this: Retained<Self> = unsafe {
            msg_send![super(this), initWithNibName: None::<&NSString>, bundle: None::<&AnyObject>]
        };
        let ivars = this.ivars();
        let view = this.view().expect("a view controller's view");
        view.setBackgroundColor(Some(&UIColor::blackColor()));
        view.layer().addSublayer(&ivars.preview);
        view.addSubview(&ivars.help);
        view.addSubview(&ivars.cancel);
        // SAFETY: the action this class defines, sent to it on a tap.
        unsafe {
            ivars.cancel.addTarget_action_forControlEvents(
                Some(&this),
                sel!(cancelScan:),
                UIControlEvents::TouchUpInside,
            );
        }
        this.setModalPresentationStyle(UIModalPresentationStyle::FullScreen);
        this
    }

    fn lay_out(&self) {
        let Some(view) = self.view() else {
            return;
        };
        let bounds = view.bounds();
        let safe = view.safeAreaInsets();
        let ivars = self.ivars();
        ivars.preview.setFrame(bounds);
        let (w, h) = (bounds.size.width, bounds.size.height);
        ivars.help.setFrame(CGRect::new(
            CGPoint::new(24.0, safe.top + 24.0),
            CGSize::new((w - 48.0).max(0.0), 72.0),
        ));
        ivars.cancel.setFrame(CGRect::new(
            CGPoint::new((w - 200.0) / 2.0, h - safe.bottom - 24.0 - 50.0),
            CGSize::new(200.0, 50.0),
        ));
    }

    fn send(&self, event: Event) {
        if let Some(tx) = self.ivars().events.lock().ok().and_then(|tx| tx.clone()) {
            let _ = tx.send(event);
        }
    }

    /// Stops the camera and leaves; the scanning thread hears nothing more.
    fn close(&self) {
        if let Ok(mut events) = self.ivars().events.lock() {
            events.take();
        }
        let session = Handed(self.ivars().session.clone());
        DispatchQueue::global_queue(dispatch2::GlobalQueueIdentifier::QualityOfService(
            dispatch2::DispatchQoS::UserInitiated,
        ))
        .exec_async(move || {
            let session = session;
            // SAFETY: stopRunning blocks: off the main thread, as Apple asks.
            unsafe { session.0.stopRunning() };
        });
        // Presented by `present`: it goes away as it came.
        self.dismissViewControllerAnimated_completion(true, None);
    }
}

thread_local! {
    /// The scanner showing (main thread), so the scanning thread can close it.
    static SHOWING: std::cell::RefCell<Option<Retained<Scanner>>> = const { std::cell::RefCell::new(None) };
}

/// The view controller in front: the key window's root, then what it
/// presents. Main thread only.
fn front_controller() -> Option<Retained<AnyObject>> {
    let app_class = AnyClass::get(c"UIApplication")?;
    // SAFETY (whole function): documented UIKit messages on the main
    // thread, each result checked for nil.
    unsafe {
        let app: Option<Retained<AnyObject>> = msg_send![app_class, sharedApplication];
        let app = app?;
        let scenes: Retained<AnyObject> = msg_send![&*app, connectedScenes];
        let scenes: Retained<AnyObject> = msg_send![&*scenes, allObjects];
        let count: usize = msg_send![&*scenes, count];
        let window_scene = AnyClass::get(c"UIWindowScene")?;
        for i in 0..count {
            let scene: Retained<AnyObject> = msg_send![&*scenes, objectAtIndex: i];
            let is_window_scene: bool = msg_send![&*scene, isKindOfClass: window_scene];
            if !is_window_scene {
                continue;
            }
            let windows: Retained<AnyObject> = msg_send![&*scene, windows];
            let n: usize = msg_send![&*windows, count];
            for j in 0..n {
                let window: Retained<AnyObject> = msg_send![&*windows, objectAtIndex: j];
                let key: bool = msg_send![&*window, isKeyWindow];
                if !key {
                    continue;
                }
                let mut controller: Option<Retained<AnyObject>> =
                    msg_send![&*window, rootViewController];
                while let Some(c) = controller.clone() {
                    let presented: Option<Retained<AnyObject>> =
                        msg_send![&*c, presentedViewController];
                    match presented {
                        Some(p) => controller = Some(p),
                        None => break,
                    }
                }
                return controller;
            }
        }
        None
    }
}

/// The back camera's capture session, finding QR codes for `delegate`.
fn session() -> Result<Retained<AVCaptureSession>, ScanError> {
    let Some(video) = (unsafe { AVMediaTypeVideo }) else {
        return Err(ScanError::Unavailable("no video".into()));
    };
    // SAFETY (whole block): AVFoundation's documented setup, each result
    // checked.
    unsafe {
        let device = AVCaptureDevice::defaultDeviceWithMediaType(video)
            .ok_or_else(|| ScanError::Unavailable("this iPhone has no camera.".into()))?;
        let input = AVCaptureDeviceInput::deviceInputWithDevice_error(&device)
            .map_err(|e| ScanError::Unavailable(e.localizedDescription().to_string()))?;
        let session = AVCaptureSession::new();
        if !session.canAddInput(&input) {
            return Err(ScanError::Unavailable("the camera is busy.".into()));
        }
        session.addInput(&input);
        Ok(session)
    }
}

/// Builds the scanner and presents it (main thread): `Ok(())` once it shows.
fn present(mtm: MainThreadMarker, events: mpsc::Sender<Event>) -> Result<(), ScanError> {
    let session = session()?;
    let output = unsafe { AVCaptureMetadataOutput::new() };
    // SAFETY: an output for this session, added before its types are set
    // (AVFoundation offers the types only once it is connected).
    unsafe {
        if !session.canAddOutput(&output) {
            return Err(ScanError::Unavailable(
                "the camera cannot find codes.".into(),
            ));
        }
        session.addOutput(&output);
    }
    let scanner = Scanner::new(mtm, session.clone(), events);
    // SAFETY: the delegate is the scanner, called on the main queue; the
    // QR type is one the output offers.
    unsafe {
        output.setMetadataObjectsDelegate_queue(
            Some(ProtocolObject::from_ref(&*scanner)),
            Some(DispatchQueue::main()),
        );
        let types = NSArray::from_slice(&[AVMetadataObjectTypeQRCode]);
        output.setMetadataObjectTypes(Some(&types));
    }
    let front = front_controller()
        .ok_or_else(|| ScanError::Unavailable("DexDrop is not in front.".into()))?;
    // SAFETY: presenting a new controller over the front one.
    unsafe {
        let _: () = msg_send![
            &*front,
            presentViewController: &*scanner,
            animated: true,
            completion: std::ptr::null::<block2::Block<dyn Fn()>>()
        ];
    }
    SHOWING.with(|s| *s.borrow_mut() = Some(scanner));
    let running = Handed(session);
    DispatchQueue::global_queue(dispatch2::GlobalQueueIdentifier::QualityOfService(
        dispatch2::DispatchQoS::UserInitiated,
    ))
    .exec_async(move || {
        let running = running;
        // SAFETY: startRunning blocks: off the main thread, as Apple asks.
        unsafe { running.0.startRunning() };
    });
    Ok(())
}

/// Whether DexDrop may use the camera, asking the first time (blocks).
fn allowed() -> Result<(), ScanError> {
    let Some(video) = (unsafe { AVMediaTypeVideo }) else {
        return Err(ScanError::Unavailable("no video".into()));
    };
    // SAFETY: a class method readable from any thread.
    let status = unsafe { AVCaptureDevice::authorizationStatusForMediaType(video) };
    if status == AVAuthorizationStatus::Authorized {
        return Ok(());
    }
    if status != AVAuthorizationStatus::NotDetermined {
        return Err(ScanError::Denied);
    }
    let (tx, rx) = mpsc::channel();
    let answered = RcBlock::new(move |granted: Bool| {
        let _ = tx.send(granted.as_bool());
    });
    // SAFETY: iOS's prompt; the handler runs once, on any queue.
    unsafe { AVCaptureDevice::requestAccessForMediaType_completionHandler(video, &answered) };
    match rx.recv() {
        Ok(true) => Ok(()),
        _ => Err(ScanError::Denied),
    }
}

pub(crate) fn backend() -> Arc<dyn Backend> {
    static ONE: OnceLock<Arc<IosScanner>> = OnceLock::new();
    ONE.get_or_init(|| Arc::new(IosScanner::default())).clone()
}

#[derive(Default)]
struct IosScanner {
    /// One scan at a time.
    scanning: Mutex<()>,
}

impl Backend for IosScanner {
    fn available(&self) -> bool {
        let Some(video) = (unsafe { AVMediaTypeVideo }) else {
            return false;
        };
        // SAFETY: a class method readable from any thread; none on the
        // simulator.
        unsafe { AVCaptureDevice::defaultDeviceWithMediaType(video) }.is_some()
    }

    fn scan(&self, wanted: &(dyn Fn(&str) -> bool + Sync)) -> Result<Option<String>, ScanError> {
        let _one = self.scanning.lock().unwrap_or_else(|e| e.into_inner());
        allowed()?;
        let (tx, rx) = mpsc::channel();
        let (shown_tx, shown_rx) = mpsc::channel();
        DispatchQueue::main().exec_async(move || {
            let mtm = MainThreadMarker::new().expect("the main queue runs on the main thread");
            let _ = shown_tx.send(present(mtm, tx));
        });
        shown_rx
            .recv()
            .map_err(|_| ScanError::Unavailable("the scanner did not open.".into()))??;
        loop {
            match rx.recv() {
                Ok(Event::Code(text)) if wanted(&text) => {
                    DispatchQueue::main().exec_async(|| {
                        if let Some(scanner) = SHOWING.with(|s| s.borrow_mut().take()) {
                            scanner.close();
                        }
                    });
                    return Ok(Some(text));
                }
                Ok(Event::Code(_)) => {}
                Ok(Event::Closed) | Err(_) => {
                    DispatchQueue::main().exec_async(|| {
                        SHOWING.with(|s| s.borrow_mut().take());
                    });
                    return Ok(None);
                }
            }
        }
    }
}

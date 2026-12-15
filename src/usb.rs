use embassy_futures::join::join3;
use embassy_rp::Peri;
use embassy_rp::bind_interrupts;
use embassy_rp::peripherals::USB;
use embassy_rp::usb as rp_usb;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_usb::class::cdc_acm::device as cdc_acm;
use embassy_usb::class::hid::device as hid;
use embassy_usb::class::hid::{HidBootProtocol, HidSubclass};

use crate::export;
use crate::usb_compat::CompatDriver;

bind_interrupts!(struct UsbIrqs {
    USBCTRL_IRQ => rp_usb::InterruptHandler<USB>;
});

const KEYBOARD_REPORT_DESCRIPTOR: &[u8] = &[
    0x05, 0x01, 0x09, 0x06, 0xA1, 0x01, 0x05, 0x07, 0x19, 0xE0, 0x29, 0xE7, 0x15, 0x00, 0x25, 0x01,
    0x75, 0x01, 0x95, 0x08, 0x81, 0x02, 0x95, 0x01, 0x75, 0x08, 0x81, 0x01, 0x95, 0x06, 0x75, 0x08,
    0x15, 0x00, 0x25, 0x65, 0x05, 0x07, 0x19, 0x00, 0x29, 0x65, 0x81, 0x00, 0x05, 0x08, 0x19, 0x01,
    0x29, 0x05, 0x95, 0x05, 0x75, 0x01, 0x91, 0x02, 0x95, 0x01, 0x75, 0x03, 0x91, 0x01, 0xC0,
];

#[embassy_executor::task]
pub async fn usb_task(
    usb: Peri<'static, USB>,
    reports: &'static Signal<CriticalSectionRawMutex, [u8; 8]>,
) {
    let mut hid_state = hid::State::new();
    let mut cdc_state = cdc_acm::State::new();
    let driver = CompatDriver::new(rp_usb::Driver::new(usb, UsbIrqs));

    let mut config = embassy_usb::Config::new(0x4653, 0x0004);
    config.manufacturer = Some("cornix");
    config.product = Some("Corne v4");
    config.serial_number = Some("1");
    config.max_power = 500;
    config.self_powered = false;

    let mut config_descriptor = [0u8; 512];
    let mut bos_descriptor = [0u8; 256];
    let mut msos_descriptor = [0u8; 256];
    let mut control_buf = [0u8; 64];

    let mut builder = embassy_usb::Builder::new(
        driver,
        config,
        &mut config_descriptor,
        &mut bos_descriptor,
        &mut msos_descriptor,
        &mut control_buf,
    );

    let hid_config = hid::Config {
        report_descriptor: KEYBOARD_REPORT_DESCRIPTOR,
        request_handler: None,
        poll_ms: 10,
        max_packet_size: 8,
        hid_subclass: HidSubclass::Boot,
        hid_boot_protocol: HidBootProtocol::Keyboard,
        interface_name: None,
    };

    let mut writer = hid::HidWriter::<_, 8>::new(&mut builder, &mut hid_state, hid_config);
    let cdc = cdc_acm::CdcAcmClass::new(&mut builder, &mut cdc_state, cdc_acm::Config::new());
    let mut device = builder.build();
    let (cdc_tx, cdc_rx) = cdc.split();

    join3(
        device.run(),
        async {
            writer.ready().await;
            loop {
                let report = reports.wait().await;
                let _ = writer.write(&report).await;
            }
        },
        export::task(cdc_rx, cdc_tx),
    )
    .await;
}

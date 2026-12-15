use embassy_futures::select::{Either, select};
use embassy_rp::pac::USB_DPRAM;
use embassy_rp::peripherals::USB;
use embassy_rp::usb as rp_usb;
use embassy_usb::driver as usb;
use embassy_usb_driver_02 as old;

/// Adapts the `embassy-usb-driver` 0.2 implementation shipped with `embassy-rp`
/// 0.10 to the 0.3 interface required by `embassy-usb` 0.7.
pub struct CompatDriver<'d> {
    inner: rp_usb::Driver<'d, USB>,
}

pub struct CompatBus<'d> {
    bus: rp_usb::Bus<'d, USB>,
    control: rp_usb::ControlPipe<'d, USB>,
    max_packet_size: u16,
}

pub struct CompatEndpointIn<'d> {
    inner: rp_usb::Endpoint<'d, USB, rp_usb::In>,
    info: usb::EndpointInfo,
}

pub struct CompatEndpointOut<'d> {
    inner: rp_usb::Endpoint<'d, USB, rp_usb::Out>,
    info: usb::EndpointInfo,
}

impl<'d> CompatDriver<'d> {
    pub fn new(inner: rp_usb::Driver<'d, USB>) -> Self {
        Self { inner }
    }
}

fn convert_ep_type(ep_type: usb::EndpointType) -> old::EndpointType {
    match ep_type {
        usb::EndpointType::Control => old::EndpointType::Control,
        usb::EndpointType::Isochronous => old::EndpointType::Isochronous,
        usb::EndpointType::Bulk => old::EndpointType::Bulk,
        usb::EndpointType::Interrupt => old::EndpointType::Interrupt,
    }
}

fn convert_addr(addr: usb::EndpointAddress) -> old::EndpointAddress {
    old::EndpointAddress::from(u8::from(addr))
}

fn interval_ms(interval: usb::EndpointInterval) -> u8 {
    if interval.microframes() == 0 {
        0
    } else {
        interval.frames().min(255) as u8
    }
}

fn convert_error(error: old::EndpointError) -> usb::EndpointError {
    match error {
        old::EndpointError::BufferOverflow => usb::EndpointError::BufferOverflow,
        old::EndpointError::Disabled => usb::EndpointError::Disabled,
    }
}

fn endpoint_is_enabled(addr: usb::EndpointAddress) -> bool {
    let index = addr.index();
    if index == 0 {
        return true;
    }

    if addr.is_in() {
        USB_DPRAM.ep_in_control(index - 1).read().enable()
    } else {
        USB_DPRAM.ep_out_control(index - 1).read().enable()
    }
}

fn endpoint_is_stalled(addr: usb::EndpointAddress) -> bool {
    let index = addr.index();
    if addr.is_in() {
        USB_DPRAM.ep_in_buffer_control(index).read().stall()
    } else {
        USB_DPRAM.ep_out_buffer_control(index).read().stall()
    }
}

fn endpoint_set_stalled(addr: usb::EndpointAddress, stalled: bool) {
    let index = addr.index();
    if index == 0 {
        let regs = embassy_rp::pac::USB;
        regs.ep_stall_arm().modify(|w| {
            if addr.is_in() {
                w.set_ep0_in(stalled);
            } else {
                w.set_ep0_out(stalled);
            }
        });
    }

    if addr.is_in() {
        USB_DPRAM
            .ep_in_buffer_control(index)
            .modify(|w| w.set_stall(stalled));
    } else {
        USB_DPRAM
            .ep_out_buffer_control(index)
            .modify(|w| w.set_stall(stalled));
    }
}

impl<'d> usb::Driver<'d> for CompatDriver<'d> {
    type EndpointOut = CompatEndpointOut<'d>;
    type EndpointIn = CompatEndpointIn<'d>;
    type Bus = CompatBus<'d>;

    fn max_speed(&self) -> usb::Speed {
        usb::Speed::Full
    }

    fn alloc_endpoint_out(
        &mut self,
        config: &usb::EndpointConfig,
    ) -> Result<Self::EndpointOut, usb::EndpointAllocError> {
        let inner = old::Driver::alloc_endpoint_out(
            &mut self.inner,
            convert_ep_type(config.ep_type),
            config.addr.map(convert_addr),
            config.max_packet_size,
            interval_ms(config.interval),
        )
        .map_err(|_| usb::EndpointAllocError)?;
        let info = usb::EndpointInfo::new(
            usb::EndpointAddress::from(u8::from(old::Endpoint::info(&inner).addr)),
            config.ep_type,
            config.max_packet_size,
            config.interval,
        );
        Ok(CompatEndpointOut { inner, info })
    }

    fn alloc_endpoint_in(
        &mut self,
        config: &usb::EndpointConfig,
    ) -> Result<Self::EndpointIn, usb::EndpointAllocError> {
        let inner = old::Driver::alloc_endpoint_in(
            &mut self.inner,
            convert_ep_type(config.ep_type),
            config.addr.map(convert_addr),
            config.max_packet_size,
            interval_ms(config.interval),
        )
        .map_err(|_| usb::EndpointAllocError)?;
        let info = usb::EndpointInfo::new(
            usb::EndpointAddress::from(u8::from(old::Endpoint::info(&inner).addr)),
            config.ep_type,
            config.max_packet_size,
            config.interval,
        );
        Ok(CompatEndpointIn { inner, info })
    }

    fn start(self, control_max_packet_size: u16) -> Self::Bus {
        let (bus, control) = old::Driver::start(self.inner, control_max_packet_size);
        CompatBus {
            bus,
            control,
            max_packet_size: control_max_packet_size,
        }
    }
}

impl<'d> usb::Bus for CompatBus<'d> {
    async fn enable(&mut self) {
        old::Bus::enable(&mut self.bus).await;
    }

    async fn disable(&mut self) {
        old::Bus::disable(&mut self.bus).await;
    }

    async fn poll(&mut self) -> usb::Event {
        let Self { bus, control, .. } = self;
        match select(old::Bus::poll(bus), old::ControlPipe::setup(control)).await {
            Either::First(event) => match event {
                old::Event::Reset => usb::Event::Reset(usb::Speed::Full),
                old::Event::Suspend => usb::Event::Suspend,
                old::Event::Resume => usb::Event::Resume,
                old::Event::PowerDetected => usb::Event::PowerDetected,
                old::Event::PowerRemoved => usb::Event::PowerRemoved,
            },
            Either::Second(packet) => usb::Event::Setup(packet),
        }
    }

    fn control_max_packet_size(&self) -> usize {
        self.max_packet_size as usize
    }

    async fn control_data_out(&mut self, buf: &mut [u8]) -> Result<usize, usb::EndpointError> {
        let max_packet_size = self.control_max_packet_size();
        let mut total = 0;
        while total < buf.len() {
            let end = (total + max_packet_size).min(buf.len());
            let last = end == buf.len();
            let read = old::ControlPipe::data_out(
                &mut self.control,
                &mut buf[total..end],
                total == 0,
                last,
            )
            .await
            .map_err(convert_error)?;
            total += read;
            if read < max_packet_size || total == buf.len() {
                break;
            }
        }
        Ok(total)
    }

    async fn control_data_in(
        &mut self,
        data: &[u8],
        needs_zlp: bool,
    ) -> Result<(), usb::EndpointDisabledError> {
        let max_packet_size = self.control_max_packet_size();
        let zlp = needs_zlp.then_some(&[][..]);
        let mut chunks = data.chunks(max_packet_size).chain(zlp).peekable();
        if chunks.peek().is_none() {
            old::ControlPipe::data_in(&mut self.control, &[], true, true)
                .await
                .map_err(|_| usb::EndpointDisabledError)?;
            return Ok(());
        }

        let mut first = true;
        while let Some(chunk) = chunks.next() {
            let last = chunks.peek().is_none();
            old::ControlPipe::data_in(&mut self.control, chunk, first, last)
                .await
                .map_err(|_| usb::EndpointDisabledError)?;
            first = false;
        }
        Ok(())
    }

    async fn control_accept(&mut self) {
        old::ControlPipe::accept(&mut self.control).await;
    }

    async fn control_reject(&mut self) {
        old::ControlPipe::reject(&mut self.control).await;
    }

    async fn control_accept_set_address(&mut self, addr: u8) {
        old::ControlPipe::accept_set_address(&mut self.control, addr).await;
    }

    async fn endpoint_set_enabled(&mut self, ep_addr: usb::EndpointAddress, enabled: bool) {
        old::Bus::endpoint_set_enabled(&mut self.bus, convert_addr(ep_addr), enabled);
    }

    fn endpoint_is_enabled(&mut self, ep_addr: usb::EndpointAddress) -> bool {
        endpoint_is_enabled(ep_addr)
    }

    async fn endpoint_set_stalled(&mut self, ep_addr: usb::EndpointAddress, stalled: bool) {
        old::Bus::endpoint_set_stalled(&mut self.bus, convert_addr(ep_addr), stalled);
    }

    fn endpoint_is_stalled(&mut self, ep_addr: usb::EndpointAddress) -> bool {
        old::Bus::endpoint_is_stalled(&mut self.bus, convert_addr(ep_addr))
    }

    async fn force_reset(&mut self) -> Result<(), usb::Unsupported> {
        old::Bus::force_reset(&mut self.bus).map_err(|_| usb::Unsupported)
    }

    async fn remote_wakeup(&mut self) -> Result<(), usb::Unsupported> {
        old::Bus::remote_wakeup(&mut self.bus)
            .await
            .map_err(|_| usb::Unsupported)
    }
}

impl<'d> usb::Endpoint for CompatEndpointIn<'d> {
    fn info(&self) -> usb::EndpointInfo {
        self.info
    }

    async fn wait_enabled(&mut self) {
        old::Endpoint::wait_enabled(&mut self.inner).await;
    }

    fn is_enabled(&self) -> bool {
        endpoint_is_enabled(self.info.addr)
    }

    async fn set_stalled(&mut self, stalled: bool) {
        endpoint_set_stalled(self.info.addr, stalled);
    }

    fn is_stalled(&self) -> bool {
        endpoint_is_stalled(self.info.addr)
    }
}

impl<'d> usb::EndpointIn for CompatEndpointIn<'d> {
    async fn write_transfer(
        &mut self,
        buf: &[u8],
        needs_zlp: bool,
    ) -> Result<(), usb::EndpointError> {
        old::EndpointIn::write_transfer(&mut self.inner, buf, needs_zlp)
            .await
            .map_err(convert_error)
    }
}

impl<'d> usb::Endpoint for CompatEndpointOut<'d> {
    fn info(&self) -> usb::EndpointInfo {
        self.info
    }

    async fn wait_enabled(&mut self) {
        old::Endpoint::wait_enabled(&mut self.inner).await;
    }

    fn is_enabled(&self) -> bool {
        endpoint_is_enabled(self.info.addr)
    }

    async fn set_stalled(&mut self, stalled: bool) {
        endpoint_set_stalled(self.info.addr, stalled);
    }

    fn is_stalled(&self) -> bool {
        endpoint_is_stalled(self.info.addr)
    }
}

impl<'d> usb::EndpointOut for CompatEndpointOut<'d> {
    async fn read_transfer(&mut self, buf: &mut [u8]) -> Result<usize, usb::EndpointError> {
        old::EndpointOut::read_transfer(&mut self.inner, buf)
            .await
            .map_err(convert_error)
    }
}

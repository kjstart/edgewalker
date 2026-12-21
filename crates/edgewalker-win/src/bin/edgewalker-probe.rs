//! Phase 0 probe: report the local Bluetooth adapter's LE roles and try to
//! publish a custom GATT service (Peripheral role).
#[cfg(windows)]
fn main() -> windows::core::Result<()> {
    use windows::Devices::Bluetooth::*;
    use windows::Devices::Bluetooth::GenericAttributeProfile::*;
    use windows::core::GUID;
    let a = BluetoothAdapter::GetDefaultAsync()?.join()?;
    println!("adapter addr={:012X}", a.BluetoothAddress()?);
    println!("classic={} le={} central={} peripheral={} ext_adv={} max_adv_len={}",
        a.IsClassicSupported()?, a.IsLowEnergySupported()?,
        a.IsCentralRoleSupported()?, a.IsPeripheralRoleSupported()?,
        a.IsExtendedAdvertisingSupported()?, a.MaxAdvertisementDataLength()?);
    let svc = GUID::from_u128(0x7a1e0001_5c4b_4f2a_9b8e_756e69484944);
    let r = GattServiceProvider::CreateAsync(svc)?.join()?;
    println!("GattServiceProvider.Create error={:?}", r.Error()?);
    let p = r.ServiceProvider()?;
    let params = GattServiceProviderAdvertisingParameters::new()?;
    params.SetIsConnectable(true)?; params.SetIsDiscoverable(true)?;
    p.StartAdvertisingWithParameters(&params)?;
    std::thread::sleep(std::time::Duration::from_millis(1500));
    println!("advertising status={:?}", p.AdvertisementStatus()?);
    p.StopAdvertising()?;
    Ok(())
}
#[cfg(not(windows))]
fn main() {}

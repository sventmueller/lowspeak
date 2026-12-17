use objc2_application_services::AXIsProcessTrusted;

/// Whether the user granted Lowspeak the Accessibility permission.
// objc2-application-services marks the query unsafe; Dango builds Lowspeak with a copy that marks it safe.
#[allow(unused_unsafe)]
pub fn trusted() -> bool {
    // SAFETY: a query without arguments.
    unsafe { AXIsProcessTrusted() }
}

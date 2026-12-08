use lifecycle::dns::DefaultResolver;
use system_configuration::core_foundation::array::CFArray;
use system_configuration::core_foundation::base::TCFType;
use system_configuration::core_foundation::dictionary::CFDictionary;
use system_configuration::core_foundation::number::CFNumber;
use system_configuration::core_foundation::string::CFString;
use system_configuration::dynamic_store::{SCDynamicStore, SCDynamicStoreBuilder};

const KEY: &str = "State:/Network/Service/C216FE0B-EC1C-4C07-906C-1B2DF90B4A3C/DNS";

pub struct DynamicStoreResolver(SCDynamicStore);

// SAFETY: The store has no callback or run-loop source, and access is serialized.
unsafe impl Send for DynamicStoreResolver {}

impl Default for DynamicStoreResolver {
    fn default() -> Self {
        // configd removes session keys when the dynamic-store session closes.
        Self(SCDynamicStoreBuilder::new("monobox-helperd-dns").session_keys(true).build())
    }
}

impl DefaultResolver for DynamicStoreResolver {
    fn set(&mut self, servers: &[String]) -> Result<(), String> {
        let servers: Vec<_> = servers.iter().map(|s| CFString::new(s)).collect();
        let value = CFDictionary::from_CFType_pairs(&[
            (CFString::new("SearchOrder"), CFNumber::from(100000i32).as_CFType()),
            (CFString::new("ServerAddresses"), CFArray::from_CFTypes(&servers).as_CFType()),
            // One empty match domain makes this a supplemental default resolver.
            (CFString::new("SupplementalMatchDomains"), CFArray::from_CFTypes(&[CFString::new("")]).as_CFType()),
        ]);
        if !self.0.set(KEY, value.into_untyped()) {
            return Err(super::sc_error("SCDynamicStoreSetValue"));
        }
        Ok(())
    }

    fn remove(&mut self) -> Result<(), String> {
        if !self.0.remove(KEY) && super::sc_status() != super::SC_STATUS_NO_KEY {
            return Err(super::sc_error("SCDynamicStoreRemoveValue"));
        }
        Ok(())
    }
}

use super::{Call, Plugin, PluginPre, extended, host::Host, types};
use wasmtime::{
    Result, Store,
    component::{Component, Linker},
};

mod legacy {
    include!(concat!(env!("OUT_DIR"), "/legacy.rs"));
}

#[derive(Clone)]
pub(super) enum PreparedPlugin {
    Extended(extended::PluginV3Pre<Call>),
    Current(PluginPre<Call>),
    Legacy(legacy::PluginPre<Call>),
}

impl PreparedPlugin {
    pub(super) fn new(linker: &Linker<Call>, component: &Component) -> Result<Self> {
        if component
            .get_export_index(None, "wormation:node/node@0.3.0")
            .is_some()
        {
            if !(["wormation:node/node@0.2.0", "rustmation:node/node@0.2.0"]
                .iter()
                .all(|name| component.get_export_index(None, name).is_none()))
            {
                return Err(wasmtime::Error::msg("ambiguous plugin protocol"));
            }
            // A fresh linker prevents a 0.3.0 guest importing the 0.2 HTTP bypass.
            let mut isolated = Linker::new(linker.engine());
            extended::PluginV3::add_to_linker::<_, wasmtime::component::HasSelf<Call>>(
                &mut isolated,
                |state| state,
            )?;
            return extended::PluginV3Pre::new(isolated.instantiate_pre(component)?)
                .map(Self::Extended);
        }
        if component
            .get_export_index(None, "wormation:node/node@0.2.0")
            .is_some()
            || component
                .get_export_index(None, "rustmation:node/node@0.2.0")
                .is_none()
        {
            return PluginPre::new(linker.instantiate_pre(component)?).map(Self::Current);
        }
        // Link the old names only for old components. Never modify signed bytes.
        let mut linker = linker.clone();
        linker.instance("rustmation:node/types@0.2.0")?;
        let mut host = linker.instance("rustmation:node/host@0.2.0")?;
        host.func_wrap("log", |mut store, (level, message)| {
            store.data_mut().log(level, message);
            Ok(())
        })?;
        host.func_wrap("http-fetch", |mut store, (request,)| {
            Ok((store.data_mut().http_fetch(request),))
        })?;
        legacy::PluginPre::new(linker.instantiate_pre(component)?).map(Self::Legacy)
    }

    pub(super) fn instantiate(&self, store: &mut Store<Call>) -> Result<Instance> {
        match self {
            Self::Extended(pre) => pre.instantiate(store).map(Instance::Extended),
            Self::Current(pre) => pre.instantiate(store).map(Instance::Current),
            Self::Legacy(pre) => pre.instantiate(store).map(Instance::Legacy),
        }
    }
}

pub(super) enum Instance {
    Extended(extended::PluginV3),
    Current(Plugin),
    Legacy(legacy::Plugin),
}

impl Instance {
    pub(super) fn call_descriptors(
        &self,
        store: &mut Store<Call>,
        policies: &mut std::collections::BTreeMap<String, extended::Policy>,
    ) -> Result<Vec<types::Descriptor>> {
        match self {
            Self::Extended(p) => extended::descriptors(p, store, policies)
                .map_err(|e| wasmtime::Error::msg(e.to_string())),
            Self::Current(p) => p.wormation_node_node().call_descriptors(store),
            Self::Legacy(p) => p.rustmation_node_node().call_descriptors(store),
        }
    }

    pub(super) fn call_output_ports(
        &self,
        store: &mut Store<Call>,
        kind: &str,
        config: &types::Json,
    ) -> Result<Vec<String>> {
        match self {
            Self::Extended(p) => p
                .wormation_node_node()
                .call_output_ports(store, kind, config),
            Self::Current(p) => p
                .wormation_node_node()
                .call_output_ports(store, kind, config),
            Self::Legacy(p) => p
                .rustmation_node_node()
                .call_output_ports(store, kind, config),
        }
    }

    pub(super) fn call_execute(
        &self,
        store: &mut Store<Call>,
        kind: &str,
        ctx: &types::Context,
    ) -> Result<Result<types::NodeResult, types::NodeError>> {
        match self {
            Self::Extended(_) => Err(wasmtime::Error::msg(
                "extended execution requires a kind policy",
            )),
            Self::Current(p) => p.wormation_node_node().call_execute(store, kind, ctx),
            Self::Legacy(p) => p.rustmation_node_node().call_execute(store, kind, ctx),
        }
    }
}

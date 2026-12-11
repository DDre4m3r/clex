use crate::ServiceState;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ViewModel {
    pub state: ServiceState,
    pub trusted_peer_count: usize,
}

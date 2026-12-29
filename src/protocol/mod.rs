//! Unix domain socket JSON-RPC 2.0 protocol, client, and server with `SO_PEERCRED` UID verification.

mod codec;
mod transport;
mod types;

#[cfg(test)]
mod tests;

pub use codec::{base64_decode, base64_encode};
pub use transport::{RpcClient, RpcServerHandle, default_socket_path, spawn_rpc_server};
pub use types::{
    AnnotateSource, CaptureCommand, CaptureDelivery, CaptureMode, DaemonRequest, DaemonStatus,
    ERR_INTERNAL_ERROR, ERR_INVALID_PARAMS, ERR_INVALID_REQUEST, ERR_METHOD_NOT_FOUND,
    ERR_PARSE_ERROR, ERR_UNAUTHORIZED, IncomingRpc, PinSource, PinSummary, RecordCommand, RpcError,
    RpcResult,
};

//! One connection to the bridge: its socket, its queue and pump, its reader, its channel bindings and the
//! commands waiting on it. Nothing of one connection reaches the next: a late release, a queued frame and an
//! outbound binding each belong to the socket they were made on, and end with it (Codex's review of #6560: the
//! reader was started once per process, so after a reconnect nothing read the new socket, the old reader's
//! releases went to the replacement's queue, and outbound bindings of the dead socket were reused).

use super::*;
use std::sync::atomic::AtomicBool;

pub(super) struct Connection {
    /// The write half; `None` once the connection ended. Control commands and the pump write whole frames
    /// under this one lock, so framing stays intact.
    writer: Mutex<Option<Stream>>,
    pub(super) queue: MediaQueue,
    /// Commands waiting for their response, by request id.
    pub(super) pending: Mutex<HashMap<u64, Arc<PendingRequest>>>,
    /// The bridge has answered a command here. One that ended before it did is not started again as it was
    /// (`LiveKitAgentManager::connected`).
    pub(super) answered: AtomicBool,
    next_request_id: AtomicU64,
    /// Outbound binary media channels: (call, user, kind) -> channel, bound once by `OpenMediaOut`.
    out_channels: Mutex<HashMap<(String, String, u8), u16>>,
    next_out_channel: AtomicU64,
    /// What this connection's bridge has said of each call's listener room: written from its events, in the
    /// order they came, and by its answer to a stop.
    pub(super) rooms: Mutex<Heard>,
    /// Said when what the bridge is owed may have changed. The manager's, shared with each connection it opens.
    pub(super) changed: Arc<Changed>,
}

impl Connection {
    fn over(writer: Option<Stream>, changed: Arc<Changed>) -> (Arc<Self>, Queued) {
        let (queue, queued) = MediaQueue::new();
        let connection = Self {
            writer: Mutex::new(writer),
            queue,
            pending: Mutex::new(HashMap::new()),
            answered: AtomicBool::new(false),
            next_request_id: AtomicU64::new(1),
            out_channels: Mutex::new(HashMap::new()),
            next_out_channel: AtomicU64::new(1),
            rooms: Mutex::default(),
            changed,
        };
        (Arc::new(connection), queued)
    }

    /// Start the pump and the reader on a bridge's stream, in that order: the queue exists before the first event
    /// can owe the bridge an answer.
    pub(super) fn open(stream: Stream, changed: Arc<Changed>) -> std::io::Result<Arc<Self>> {
        let reader_stream = stream.try_clone()?;
        let (connection, queued) = Self::over(Some(stream), changed);
        let pump = Arc::clone(&connection);
        std::thread::spawn(move || media_pump_loop(&queued, &pump));
        let reader = Arc::clone(&connection);
        std::thread::spawn(move || {
            reader_loop(reader_stream, &reader);
            reader.end();
        });
        Ok(connection)
    }

    /// A connection with no socket, and its queue's far end: what the reader's handlers queue is read there.
    #[cfg(test)]
    pub(super) fn unconnected() -> (Arc<Self>, Queued) {
        Self::over(None, Arc::default())
    }

    pub(super) fn alive(&self) -> bool {
        self.writer.lock().is_some()
    }

    /// End this connection: close its socket (the reader's read fails and it stops), stop its pump, fail every
    /// command still waiting on it, and say that what the bridge is owed changed (its rooms went with it).
    /// Safe to call from either thread, and twice.
    pub(super) fn end(&self) {
        // Taken in a statement of its own: the writer is free again before anything below runs.
        let open = self.writer.lock().take();
        let ended_here = open.is_some();
        if let Some(stream) = open {
            match stream.shutdown(std::net::Shutdown::Both) {
                // a peer that already closed the socket refuses the shutdown; it is closed either way
                Ok(()) | Err(_) => {}
            }
        }
        self.queue.close();
        let waiting: Vec<_> = self.pending.lock().drain().collect();
        for (request_id, request) in waiting {
            *request.response.lock() = Some(BridgeResponse {
                request_id,
                success: false,
                error: Some("the bridge connection ended before it answered".to_string()),
                data: None,
                join_refused: None,
            });
            request.signal.notify_all();
        }
        if ended_here {
            self.changed.say();
        }
    }

    /// Write one whole frame. A failed write ends the connection.
    fn write(&self, parts: &[&[u8]]) -> std::io::Result<()> {
        let mut writer = self.writer.lock();
        let Some(stream) = writer.as_mut() else {
            return Err(std::io::Error::new(std::io::ErrorKind::NotConnected, "the bridge connection ended"));
        };
        let written = parts.iter().try_for_each(|part| stream.write_all(part));
        drop(writer);
        if written.is_err() {
            self.end();
        }
        written
    }

    /// Send a command and wait for its response (up to 30 s).
    pub(super) fn command(&self, command: BridgeCommand, binary: Option<&[u8]>) -> Result<BridgeResponse, String> {
        let request_id = self.next_request_id.fetch_add(1, Ordering::Relaxed);

        let mut envelope = serde_json::to_value(&command) // wire protocol: the bridge socket's control envelope is JSON, and the request id is added to it as a field
            .map_err(|e| format!("Serialize error: {}", e))?;
        let Some(fields) = envelope.as_object_mut() else {
            return Err("Serialize error: bridge command did not serialize to a JSON object".to_string());
        };
        fields.insert("request_id".to_string(), request_id.into());
        let json_bytes = serde_json::to_vec(&envelope) // wire protocol: the control envelope's bytes on the bridge socket
            .map_err(|e| format!("Serialize error: {}", e))?;
        let frame = continuum_bridge_protocol::encode_frame(&json_bytes, binary);

        let pending_req = Arc::new(PendingRequest { response: Mutex::new(None), signal: Condvar::new() });
        self.pending.lock().insert(request_id, pending_req.clone());
        if let Err(e) = self.write(&[frame.as_slice()]) {
            self.pending.lock().remove(&request_id);
            return Err(format!("Bridge write failed: {}", e));
        }

        // Wait for response (30s timeout)
        let mut guard = pending_req.response.lock();
        let timeout = std::time::Duration::from_secs(30);
        let timed_out = pending_req.signal.wait_while_for(&mut guard, |r| r.is_none(), timeout);
        if timed_out.timed_out() {
            self.pending.lock().remove(&request_id);
            return Err("Bridge command timed out after 30s".to_string());
        }
        guard.take().ok_or_else(|| "No response received".to_string())
    }

    /// Bind (once per connection) the outbound binary channel for `(call, user, kind)`. The control round-trip
    /// happens on the first frame of a stream; every frame after rides the binary plane with no identity and
    /// no JSON.
    pub(super) fn out_channel(
        &self,
        call_id: &str,
        user_id: &str,
        kind: continuum_bridge_protocol::MediaKind,
    ) -> Result<u16, String> {
        let key = (call_id.to_string(), user_id.to_string(), kind as u8);
        if let Some(ch) = self.out_channels.lock().get(&key) {
            return Ok(*ch);
        }
        let channel = self.next_out_channel.fetch_add(1, Ordering::Relaxed) as u16;
        let resp = self.command(
            BridgeCommand::OpenMediaOut { protocol: Some(continuum_bridge_protocol::PROTOCOL), channel, kind, call_id: call_id.to_string(), user_id: user_id.to_string() },
            None,
        )?;
        if !resp.success {
            return Err(refusal(resp));
        }
        let opened = resp.data.and_then(|data| serde_json::from_value::<continuum_bridge_protocol::Opened>(data).ok());
        if let Err(mismatch) = continuum_bridge_protocol::agrees(opened.and_then(|opened| opened.protocol)) {
            continuum_base::probe!(class = "media.pump.protocol_mismatch", module = "livekit-bridge", kind = ?kind, reason = %mismatch, "no media is bound with this bridge: nothing of it is played or shown");
            return Err(mismatch.to_string());
        }
        self.out_channels.lock().insert(key, channel);
        continuum_base::probe!(
            class = "media.pump.channel_open",
            module = "livekit-bridge",
            channel = channel as u64,
            "outbound media channel bound — identity once, binary frames from here on"
        );
        Ok(channel)
    }
}

/// Why the bridge refused a command, in its words.
pub(super) fn refusal(resp: BridgeResponse) -> String {
    resp.error.unwrap_or_else(|| "the bridge refused the command and gave no reason".to_string()) // unwrap_or_else: the protocol's error text is optional; a refusal without one is still reported as a refusal
}

/// The connection's pump: drain its queue onto its socket. On its own thread, so a slow or stalled bridge shows
/// as dropped and shed media (counted) and never blocks a speak turn or the render loop. Each write is whole
/// frame parts back to back under the connection's writer lock, the payload moved here and never copied into a
/// combined frame. It stops when the connection ends, from either side.
fn media_pump_loop(queued: &Queued, connection: &Connection) {
    let mut tally = super::super::pump_tally::PumpTally::new(std::time::Duration::from_secs(1));
    while let Some(item) = queued.recv() {
        let start = std::time::Instant::now();
        let dims = item.dims.as_ref().map_or(&[][..], |dims| &dims[..]);
        if let Err(e) = connection.write(&[&item.header[..], dims, item.payload.as_slice()]) {
            clog_warn!("🌉 media pump write failed ({}): {}", item.kind, e);
            return;
        }
        // Timing per write: lock wait + kernel copy together. Steady state is tens of µs; a growing
        // write_us trend means the bridge socket buffer is backing up, the drop counter's leading indicator.
        if let Some(s) = tally.record(item.wire_len() as u64, start.elapsed().as_micros() as u64) {
            continuum_base::probe!(
                class = "media.pump.write",
                module = "livekit-bridge",
                kind = item.kind,
                frames = s.frames,
                bytes = s.bytes,
                max_write_us = s.max_us,
                span_ms = s.span_ms
            );
        }
    }
}

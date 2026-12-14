import { DurableObject } from "cloudflare:workers";

const ROOM_RE = /^[0-9a-fA-F]{32,64}$/;
const DEVICE_RE = /^[A-Za-z0-9_-]{1,64}$/;
const MAX_PAYLOAD_BYTES = 256 * 1024;

function jsonResp(body, status = 200) {
  return new Response(JSON.stringify(body), {
    status,
    headers: {
      "content-type": "application/json; charset=utf-8",
      "cache-control": "no-store",
      "access-control-allow-origin": "*",
    },
  });
}

export default {
  async fetch(request, env) {
    const url = new URL(request.url);

    if (request.method === "GET" && url.pathname === "/health") {
      return jsonResp({ ok: true, version: 1 });
    }

    if (request.method === "GET" && url.pathname === "/ws") {
      if ((request.headers.get("Upgrade") || "").toLowerCase() !== "websocket") {
        return jsonResp({ ok: false, error: "Expected WebSocket Upgrade" }, 426);
      }
      const room = (url.searchParams.get("room") || "").trim();
      const device = (url.searchParams.get("device") || "").trim();
      if (!ROOM_RE.test(room) || !DEVICE_RE.test(device)) {
        return jsonResp({ ok: false, error: "Invalid room or device parameter" }, 400);
      }

      const id = env.CONNECT_ROOM.idFromName(room.toLowerCase());
      const stub = env.CONNECT_ROOM.get(id);
      return stub.fetch(request);
    }

    return jsonResp({ ok: false, error: "Not found" }, 404);
  },
};

export class ConnectRoom extends DurableObject {
  constructor(ctx, env) {
    super(ctx, env);
    // Keep idle WebSockets hibernated with zero compute cost on Cloudflare's Free plan.
    this.ctx.setWebSocketAutoResponse(new WebSocketRequestResponsePair("ping", "pong"));
  }

  async fetch(request) {
    const url = new URL(request.url);
    const deviceId = (url.searchParams.get("device") || "").trim();
    if (!DEVICE_RE.test(deviceId)) {
      return jsonResp({ ok: false, error: "Invalid device" }, 400);
    }

    // Close any stale socket previously registered for this exact deviceId.
    for (const stale of this.ctx.getWebSockets(deviceId)) {
      try {
        stale.close(1000, "replaced");
      } catch {
        // Ignore already-closed sockets
      }
    }

    const pair = new WebSocketPair();
    const [client, server] = Object.values(pair);

    this.ctx.acceptWebSocket(server, [deviceId]);
    server.serializeAttachment({
      deviceId,
      encPresence: null,
      updatedAt: Date.now(),
    });

    // Send an immediate snapshot of all currently connected peers in this room.
    const peers = [];
    for (const ws of this.ctx.getWebSockets()) {
      if (ws === server) continue;
      const att = this.readAttachment(ws);
      if (!att || !att.deviceId || att.deviceId === deviceId || !att.encPresence) continue;
      peers.push({
        device_id: att.deviceId,
        enc: att.encPresence,
        updated_at: att.updatedAt || Date.now(),
      });
    }

    try {
      server.send(JSON.stringify({ type: "peers_snapshot", peers }));
    } catch {
      // Socket closed before snapshot delivery
    }

    return new Response(null, { status: 101, webSocket: client });
  }

  async webSocketMessage(ws, raw) {
    const text = typeof raw === "string" ? raw : new TextDecoder().decode(raw);
    if (text.length > MAX_PAYLOAD_BYTES) {
      try {
        ws.close(1009, "payload too large");
      } catch {
        // Ignore
      }
      return;
    }

    let msg;
    try {
      msg = JSON.parse(text);
    } catch {
      return;
    }
    if (!msg || typeof msg !== "object") return;

    const att = this.readAttachment(ws);
    if (!att || !att.deviceId) return;
    const deviceId = att.deviceId;

    if (msg.type === "presence" && typeof msg.enc === "string" && msg.enc.length > 0) {
      const updatedAt = Date.now();
      ws.serializeAttachment({
        deviceId,
        encPresence: msg.enc,
        updatedAt,
      });
      const out = JSON.stringify({
        type: "peer_presence",
        device_id: deviceId,
        enc: msg.enc,
        updated_at: updatedAt,
      });
      for (const peerWs of this.ctx.getWebSockets()) {
        if (peerWs === ws) continue;
        try {
          peerWs.send(out);
        } catch {
          // Ignore broken peer socket
        }
      }
      return;
    }

    if (
      msg.type === "signal" &&
      typeof msg.to === "string" &&
      DEVICE_RE.test(msg.to) &&
      typeof msg.enc === "string" &&
      msg.enc.length > 0
    ) {
      const out = JSON.stringify({
        type: "signal",
        from: deviceId,
        enc: msg.enc,
      });
      for (const targetWs of this.ctx.getWebSockets(msg.to)) {
        if (targetWs === ws) continue;
        try {
          targetWs.send(out);
        } catch {
          // Ignore broken target socket
        }
      }
    }
  }

  async webSocketClose(ws) {
    this.notifyPeerLeft(ws);
  }

  async webSocketError(ws) {
    this.notifyPeerLeft(ws);
  }

  readAttachment(ws) {
    try {
      return ws.deserializeAttachment();
    } catch {
      return null;
    }
  }

  notifyPeerLeft(closedWs) {
    const att = this.readAttachment(closedWs);
    if (!att || !att.deviceId) return;
    const deviceId = att.deviceId;

    // Skip peer_left if a newer replacement socket for the same deviceId is already active.
    const replacements = this.ctx.getWebSockets(deviceId);
    if (replacements.some((s) => s !== closedWs)) {
      return;
    }

    const out = JSON.stringify({
      type: "peer_left",
      device_id: deviceId,
    });
    for (const peerWs of this.ctx.getWebSockets()) {
      if (peerWs === closedWs) continue;
      try {
        peerWs.send(out);
      } catch {
        // Ignore broken peer socket
      }
    }
  }
}

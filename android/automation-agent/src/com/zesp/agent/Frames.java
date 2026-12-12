package com.zesp.agent;

import java.io.BufferedInputStream;
import java.io.BufferedOutputStream;
import java.io.DataInputStream;
import java.io.DataOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;

/** Length-prefixed frames `{kind u8, seq u32, len u32, payload}`, mirrored in services/automation/protocol.rs. */
final class Frames {
    static final byte HELLO = 1;
    static final byte RESULT = 2;
    static final byte IMAGE = 3;
    static final byte ERROR = 4;
    static final byte HEARTBEAT = 5;
    static final byte TREE = 16;
    static final byte SCREENSHOT = 17;
    static final byte BYE = 18;
    static final byte MARK = 19;
    static final byte SETTLE = 20;

    private static final int MAX_REQUEST = 1 << 20;
    private static final byte[] EMPTY = new byte[0];

    static final class Frame {
        final byte kind;
        final int seq;
        final byte[] payload;

        Frame(byte kind, int seq, byte[] payload) {
            this.kind = kind;
            this.seq = seq;
            this.payload = payload;
        }

        String text() {
            return new String(payload, StandardCharsets.UTF_8);
        }
    }

    private final DataInputStream in;
    private final DataOutputStream out;

    Frames(InputStream in, OutputStream out) {
        this.in = new DataInputStream(new BufferedInputStream(in));
        this.out = new DataOutputStream(new BufferedOutputStream(out, 64 * 1024));
    }

    Frame read() throws IOException {
        byte kind = in.readByte();
        int seq = in.readInt();
        int length = in.readInt();
        if (length < 0 || length > MAX_REQUEST) {
            throw new IOException("Bad frame length " + length);
        }
        byte[] payload = new byte[length];
        in.readFully(payload);
        return new Frame(kind, seq, payload);
    }

    /** Called from the request loop and the heartbeat thread, so whole frames are written under one lock. */
    synchronized void write(byte kind, int seq, byte[] payload) throws IOException {
        out.writeByte(kind);
        out.writeInt(seq);
        out.writeInt(payload.length);
        out.write(payload);
        out.flush();
    }

    void write(byte kind, int seq, String json) throws IOException {
        write(kind, seq, json.getBytes(StandardCharsets.UTF_8));
    }

    void heartbeat() throws IOException {
        write(HEARTBEAT, 0, EMPTY);
    }
}

package ro.cloudinbuzunar.monitor;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

import java.util.ArrayDeque;
import java.util.ArrayList;
import java.util.List;

/** Packets of the sensor node that the server has not confirmed yet, oldest first. */
final class NodeOutbox {
    /** About eight hours of readings; beyond that the oldest are lost. */
    static final int KEPT = 3000;
    static final int BATCH = 200;

    static final class Packet {
        final int kind;
        final long at;
        final byte[] data;

        Packet(int kind, long at, byte[] data) {
            this.kind = kind;
            this.at = at;
            this.data = data;
        }
    }

    private final ArrayDeque<Packet> waiting = new ArrayDeque<>();

    synchronized void add(Packet packet) {
        while (waiting.size() >= KEPT) {
            waiting.removeFirst();
        }

        waiting.addLast(packet);
    }

    /** The oldest packets; they stay here until {@link #sent}. */
    synchronized List<Packet> next() {
        List<Packet> batch = new ArrayList<>();

        for (Packet packet : waiting) {
            if (batch.size() == BATCH) {
                break;
            }

            batch.add(packet);
        }

        return batch;
    }

    synchronized void sent(List<Packet> batch) {
        waiting.removeAll(batch);
    }

    synchronized int size() {
        return waiting.size();
    }

    static JSONObject body(List<Packet> batch, Integer rssi) throws JSONException {
        JSONArray items = new JSONArray();

        for (Packet packet : batch) {
            items.put(
                new JSONObject()
                    .put("c", packet.kind)
                    .put("at", packet.at)
                    .put("d", hex(packet.data))
            );
        }

        return new JSONObject().put("items", items).putOpt("rssi", rssi);
    }

    /** Null when the text is not hex. */
    static byte[] bytes(String hex) {
        if (hex.length() % 2 != 0) {
            return null;
        }

        byte[] data = new byte[hex.length() / 2];

        for (int index = 0; index < data.length; index++) {
            int high = Character.digit(hex.charAt(index * 2), 16);
            int low = Character.digit(hex.charAt(index * 2 + 1), 16);

            if (high < 0 || low < 0) {
                return null;
            }

            data[index] = (byte) (high << 4 | low);
        }

        return data;
    }

    static String hex(byte[] data) {
        StringBuilder text = new StringBuilder(data.length * 2);

        for (byte value : data) {
            text.append(Character.forDigit(value >> 4 & 15, 16))
                .append(Character.forDigit(value & 15, 16));
        }

        return text.toString();
    }
}

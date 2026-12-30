package ro.cloudinbuzunar.monitor;

import static org.junit.Assert.assertArrayEquals;
import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

import java.util.List;
import java.util.UUID;

public final class NodeTest {
    private static NodeOutbox.Packet packet(long at) {
        return new NodeOutbox.Packet(2, at, new byte[] {1, 0x1f, (byte) 0xff, 0});
    }

    @Test
    public void keepsPacketsUntilTheServerHasThem() {
        NodeOutbox outbox = new NodeOutbox();

        for (int at = 0; at < NodeOutbox.BATCH + 5; at++) {
            outbox.add(packet(at));
        }

        List<NodeOutbox.Packet> batch = outbox.next();
        assertEquals(NodeOutbox.BATCH, batch.size());
        assertEquals(0, batch.get(0).at);
        assertEquals("a failed request takes nothing out", batch, outbox.next());

        // A packet that came during the request is not lost with the confirmed ones.
        outbox.add(packet(9_999));
        outbox.sent(batch);
        assertEquals(6, outbox.size());
        assertEquals(NodeOutbox.BATCH, outbox.next().get(0).at);
        assertEquals(9_999, outbox.next().get(5).at);
    }

    @Test
    public void forgetsTheOldestWhenTheServerIsAwayForLong() {
        NodeOutbox outbox = new NodeOutbox();

        for (int at = 0; at < NodeOutbox.KEPT + 10; at++) {
            outbox.add(packet(at));
        }

        assertEquals(NodeOutbox.KEPT, outbox.size());
        assertEquals(10, outbox.next().get(0).at);
    }

    @Test
    public void writesBytesAsHex() {
        assertEquals("011fff00", NodeOutbox.hex(packet(0).data));
        assertEquals("", NodeOutbox.hex(new byte[0]));
        assertArrayEquals(packet(0).data, NodeOutbox.bytes("011fFF00"));
        assertNull(NodeOutbox.bytes("0"));
        assertNull(NodeOutbox.bytes("0x"));
    }

    @Test
    public void onlyAnEarthquakeAndSmokeAreShownAtHome() {
        assertTrue(AlertNotifier.evenAtHome("room:earthquake"));
        assertTrue(AlertNotifier.evenAtHome("room:earthquake:confirmed"));
        assertTrue(AlertNotifier.evenAtHome("room:smoke"));

        for (String key : new String[] {"", "room:light", "room:moved", "earthquake:20261229_1", "room:earthquake:x"}) {
            assertFalse(key, AlertNotifier.evenAtHome(key));
        }
    }

    @Test
    public void readsTheKindFromTheCharacteristic() {
        assertEquals(2, NodeLink.kind(UUID.fromString("7b0c0002-5e7a-4c5b-9d3e-53a1c1b0e7d1")));
        assertEquals(0x1a, NodeLink.kind(UUID.fromString("7b0c001a-5e7a-4c5b-9d3e-53a1c1b0e7d1")));
        assertEquals(-1, NodeLink.kind(UUID.fromString("00002a19-0000-1000-8000-00805f9b34fb")));
    }

    @Test
    public void waitsLongerAfterEveryFailure() {
        NodeRetry retry = new NodeRetry();
        long previous = 0;

        for (int attempt = 0; attempt < 5; attempt++) {
            long pause = retry.next();
            assertTrue(pause > previous);
            previous = pause;
        }

        assertEquals(previous, retry.next());
        retry.worked();
        assertTrue(retry.next() < previous);
    }
}

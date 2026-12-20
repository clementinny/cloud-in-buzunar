package ro.cloudinbuzunar.monitor;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertNull;

import org.junit.Test;

public final class ServerReachabilityTest {
    @Test
    public void classifiesServerAddresses() {
        assertEquals(ServerReachability.Kind.TAILSCALE, ServerReachability.classify("https://100.79.176.74:8443"));
        assertEquals(ServerReachability.Kind.TAILSCALE, ServerReachability.classify("https://galaxy-a70.tail1234.ts.net"));
        assertEquals(ServerReachability.Kind.PRIVATE, ServerReachability.classify("https://192.168.1.128:8443/"));
        assertEquals(ServerReachability.Kind.PRIVATE, ServerReachability.classify("http://10.0.0.5"));
        assertEquals(ServerReachability.Kind.PRIVATE, ServerReachability.classify("http://172.20.1.1"));
        assertEquals(ServerReachability.Kind.PUBLIC, ServerReachability.classify("https://100.128.0.1"));
        assertEquals(ServerReachability.Kind.PUBLIC, ServerReachability.classify("https://example.com"));
        assertEquals(ServerReachability.Kind.PUBLIC, ServerReachability.classify("not a url"));
    }

    @Test
    public void pausesOnlyWhenTheNetworkCannotReachTheServer() {
        assertNotNull(ServerReachability.pauseReason(ServerReachability.Kind.TAILSCALE, false, true));
        assertNull(ServerReachability.pauseReason(ServerReachability.Kind.TAILSCALE, true, false));
        assertNotNull(ServerReachability.pauseReason(ServerReachability.Kind.PRIVATE, false, false));
        assertNull(ServerReachability.pauseReason(ServerReachability.Kind.PRIVATE, false, true));
        assertNull(ServerReachability.pauseReason(ServerReachability.Kind.PRIVATE, true, false));
        assertNull(ServerReachability.pauseReason(ServerReachability.Kind.PUBLIC, false, false));
    }
}

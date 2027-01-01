package dev.servicemonitor.android;

import org.junit.Test;

import java.net.URI;
import java.util.List;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertThrows;
import static org.junit.Assert.assertTrue;

public class ConnectionSettingsTest {
    @Test
    public void normalizesServerOriginAndPreservesCustomPort() {
        assertEquals(URI.create("https://monitor.example"),
                ConnectionSettings.parseOrigin(" HTTPS://Monitor.Example:443/ "));
        assertEquals(URI.create("https://monitor.example:8443"),
                ConnectionSettings.parseOrigin("https://monitor.example:8443/"));
        assertEquals("https://monitor.example/",
                new ConnectionSettings(ConnectionSettings.parseOrigin("https://monitor.example"), null).dashboardUrl());
    }

    @Test
    public void permitsPlainHttpForLoopbackServers() {
        assertEquals(URI.create("http://localhost:9137"), ConnectionSettings.parseOrigin("http://LOCALHOST:9137"));
        assertEquals(URI.create("http://127.0.0.1"), ConnectionSettings.parseOrigin("http://127.0.0.1:80"));
        assertEquals(URI.create("http://[::1]:9137"), ConnectionSettings.parseOrigin("http://[::1]:9137/"));
        assertThrows(IllegalArgumentException.class,
                () -> ConnectionSettings.parseOrigin("http://localhost.example:9137"));
        assertThrows(IllegalArgumentException.class,
                () -> ConnectionSettings.parseOrigin("http://monitor.example"));
    }

    @Test
    public void rejectsServerCredentialsAndNonOriginAddresses() {
        for (String url : List.of("monitor.example", "//monitor.example", "file:///tmp/monitor", "blob:opaque",
                "https://user:pass@monitor.example", "https://monitor.example/ui", "https://monitor.example/?q=1",
                "https://monitor.example/#policies", "https://monitor.example:", "https://monitor.example:0",
                "https://monitor.example:65536")) {
            assertThrows(url, IllegalArgumentException.class, () -> ConnectionSettings.parseOrigin(url));
        }
    }

    @Test
    public void normalizesOptionalSocksAddressAndDefaultPort() {
        URI origin = ConnectionSettings.parseOrigin("https://monitor.example");
        assertNull(ConnectionSettings.parseProxy("  "));
        assertEquals("", new ConnectionSettings(origin, null).proxyAddress());

        URI proxy = ConnectionSettings.parseProxy(" Proxy.Example ");
        assertEquals(URI.create("socks://proxy.example:1080"), proxy);
        assertEquals("proxy.example:1080", new ConnectionSettings(origin, proxy).proxyAddress());
        assertEquals(URI.create("socks://127.0.0.1:8888"), ConnectionSettings.parseProxy("127.0.0.1:8888"));
        assertEquals(URI.create("socks://[2001:db8::a]:1081"), ConnectionSettings.parseProxy("[2001:DB8::A]:1081"));
    }

    @Test
    public void rejectsProxyCredentialsAndMalformedAddresses() {
        for (String address : List.of("user:pass@proxy.example:1080", "http://proxy.example:1080", "proxy.example/",
                "proxy.example?key=value", "proxy.example#fragment", "proxy.example:", "proxy.example:0",
                "proxy.example:65536", "proxy.example:abc", "2001:db8::1", "[fe80::1%eth0]:1080")) {
            assertThrows(address, IllegalArgumentException.class, () -> ConnectionSettings.parseProxy(address));
        }
    }

    @Test
    public void confinesNavigationToTheConfiguredOrigin() {
        var connection = new ConnectionSettings(ConnectionSettings.parseOrigin("https://monitor.example"), null);
        assertTrue(connection.sameOrigin(ConnectionSettings.webOrigin("HTTPS://MONITOR.EXAMPLE:443/?x=1")));
        for (String url : List.of("https://elsewhere.example/", "http://monitor.example",
                "https://monitor.example:8443", "https://monitor.example.net/",
                "https://user@monitor.example", "https://monitor.example@elsewhere.example/",
                "intent://open", "javascript:alert(1)", "file:///data", "about:blank", "data:text/html,hi")) {
            assertFalse(url, connection.sameOrigin(ConnectionSettings.webOrigin(url)));
        }
        assertFalse(connection.sameOrigin(null));
    }
}

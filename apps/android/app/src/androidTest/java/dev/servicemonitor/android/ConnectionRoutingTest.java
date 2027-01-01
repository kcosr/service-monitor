package dev.servicemonitor.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertTrue;

import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.os.SystemClock;
import android.view.View;
import android.webkit.WebView;
import android.widget.EditText;
import android.widget.FrameLayout;
import android.widget.TextView;

import androidx.test.core.app.ActivityScenario;
import androidx.test.ext.junit.runners.AndroidJUnit4;
import androidx.test.platform.app.InstrumentationRegistry;
import androidx.webkit.WebViewFeature;

import org.junit.Test;
import org.junit.runner.RunWith;

import java.io.BufferedReader;
import java.io.DataInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.net.InetAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.nio.charset.StandardCharsets;
import java.util.HashMap;
import java.util.Locale;
import java.util.Map;
import java.util.concurrent.BlockingQueue;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.LinkedBlockingQueue;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.concurrent.atomic.AtomicReference;
import java.util.function.Predicate;

@RunWith(AndroidJUnit4.class)
public final class ConnectionRoutingTest {
    private static final String LOOPBACK = "127.0.0.1";
    private static final String SESSION = "svcmon_android_test_session=active";
    private static final int WAIT_SECONDS = 40;

    @Test
    public void offlineSetupRoutesDashboardAndSessionThroughSocksUntilDisabled() throws Exception {
        assertTrue("The test device needs a current Android System WebView",
                WebViewFeature.isFeatureSupported(WebViewFeature.PROXY_OVERRIDE));
        Context context = InstrumentationRegistry.getInstrumentation().getTargetContext();
        SharedPreferences settings = context.getSharedPreferences(MainActivity.PREFERENCES, Context.MODE_PRIVATE);
        String previousOrigin = settings.getString(MainActivity.SERVER, null);
        String previousProxy = settings.getString(MainActivity.PROXY, null);
        assertTrue(settings.edit().remove(MainActivity.SERVER).remove(MainActivity.PROXY).commit());

        Site directSite = new Site("direct");
        Site proxySite = new Site("proxied");
        AtomicBoolean proxyAvailable = new AtomicBoolean(true);
        try (TcpEndpoint direct = new TcpEndpoint(directSite::serve);
                TcpEndpoint socks = new TcpEndpoint(socket -> {
                    boolean available = proxyAvailable.get();
                    receiveSocksConnect(socket, direct.port(), available);
                    if (available) proxySite.serve(socket);
                });
                ActivityScenario<MainActivity> scenario = ActivityScenario.launch(MainActivity.class)) {
            String origin = "http://localhost:" + direct.port();
            scenario.onActivity(activity -> {
                assertEquals(View.VISIBLE, activity.findViewById(R.id.connection_form).getVisibility());
                FrameLayout browser = activity.findViewById(R.id.browser);
                assertEquals(0, browser.getChildCount());
                ((EditText) activity.findViewById(R.id.server_url)).setText(origin);
                ((EditText) activity.findViewById(R.id.proxy_address)).setText(socks.address());
                activity.findViewById(R.id.connect).performClick();
            });

            proxySite.awaitHostedSession();
            awaitUi(scenario, "the hosted dashboard to render the proxied response", activity -> hasTitle(activity, "proxied"));
            assertEquals(origin, settings.getString(MainActivity.SERVER, null));
            assertEquals(socks.address(), settings.getString(MainActivity.PROXY, null));

            int successfulConnections = socks.connectionCount();
            proxyAvailable.set(false);
            scenario.recreate();
            awaitProxyError(scenario);
            assertTrue("The failing proxy must receive a connection", socks.connectionCount() > successfulConnections);
            assertEquals("While SOCKS is enabled, even loopback must use it", 0, direct.connectionCount());

            proxyAvailable.set(true);
            scenario.onActivity(activity -> activity.findViewById(R.id.retry).performClick());
            proxySite.awaitHostedSession();
            awaitUi(scenario, "the hosted dashboard to render after Retry", activity -> hasTitle(activity, "proxied"));
            assertEquals(0, direct.connectionCount());

            proxyAvailable.set(false);
            scenario.recreate();
            awaitProxyError(scenario);
            editProxy(scenario, origin, "");
            directSite.awaitHostedSession();
            assertTrue("A route change must clear the cookie set by the previous server",
                    !directSite.firstPage.headers().getOrDefault("cookie", "").contains(SESSION));
            awaitUi(scenario, "the hosted dashboard to render the direct response", activity -> hasTitle(activity, "direct"));
            assertEquals("", settings.getString(MainActivity.PROXY, null));
        } finally {
            settings.edit().putString(MainActivity.SERVER, previousOrigin).putString(MainActivity.PROXY, previousProxy).commit();
        }
    }

    @Test
    public void editConnectionShortcutReopensEditorAndCancelReturnsToLiveDashboard() throws Exception {
        Context context = InstrumentationRegistry.getInstrumentation().getTargetContext();
        SharedPreferences settings = context.getSharedPreferences(MainActivity.PREFERENCES, Context.MODE_PRIVATE);
        String previousOrigin = settings.getString(MainActivity.SERVER, null);
        String previousProxy = settings.getString(MainActivity.PROXY, null);
        Site site = new Site("direct");
        try (TcpEndpoint direct = new TcpEndpoint(site::serve)) {
            String origin = "http://" + direct.address();
            assertTrue(settings.edit().putString(MainActivity.SERVER, origin).putString(MainActivity.PROXY, "").commit());
            try (ActivityScenario<MainActivity> scenario = ActivityScenario.launch(MainActivity.class)) {
                site.awaitHostedSession();
                awaitUi(scenario, "the hosted dashboard", activity -> hasTitle(activity, "direct"));
                // Mark the live WebView DOM so we prove the shortcut did not recreate the task.
                scenario.onActivity(activity -> webView(activity).evaluateJavascript("document.title = 'live-session';", null));
                awaitUi(scenario, "the live session marker", activity -> hasTitle(activity, "live-session"));

                Intent shortcut = new Intent(context, EditConnectionShortcutActivity.class)
                        .setAction(MainActivity.ACTION_EDIT_CONNECTION)
                        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK
                                | Intent.FLAG_ACTIVITY_CLEAR_TASK
                                | Intent.FLAG_ACTIVITY_TASK_ON_HOME);
                context.startActivity(shortcut);
                awaitUi(scenario, "the connection editor opened via the static shortcut trampoline",
                        activity -> activity.findViewById(R.id.connection_form).getVisibility() == View.VISIBLE
                                && origin.equals(((EditText) activity.findViewById(R.id.server_url)).getText().toString()));
                scenario.onActivity(activity -> activity.findViewById(R.id.cancel_connection).performClick());
                awaitUi(scenario, "Cancel to return to the untouched live WebView",
                        activity -> activity.findViewById(R.id.connection_form).getVisibility() == View.GONE
                                && hasTitle(activity, "live-session"));
            }
        } finally {
            settings.edit().putString(MainActivity.SERVER, previousOrigin).putString(MainActivity.PROXY, previousProxy).commit();
        }
    }

    @Test
    public void rejectsForeignOriginsAndRecoversFromServerErrors() throws Exception {
        Context context = InstrumentationRegistry.getInstrumentation().getTargetContext();
        SharedPreferences settings = context.getSharedPreferences(MainActivity.PREFERENCES, Context.MODE_PRIVATE);
        String previousOrigin = settings.getString(MainActivity.SERVER, null);
        String previousProxy = settings.getString(MainActivity.PROXY, null);
        AtomicBoolean available = new AtomicBoolean(false);
        Site site = new Site("ready");
        try (TcpEndpoint foreign = new TcpEndpoint(socket -> {
                    throw new AssertionError("Unexpected connection outside configured origin");
                });
                TcpEndpoint direct = new TcpEndpoint(socket -> {
                    if (available.get()) {
                        site.serve(socket);
                    } else {
                        if (socket.getInputStream().read() != -1) {
                            Site.respond(socket, "503 Service Unavailable", "text/plain", "", "Try later");
                        }
                    }
                })) {
            String origin = "http://" + direct.address();
            assertTrue(settings.edit().putString(MainActivity.SERVER, origin).putString(MainActivity.PROXY, "").commit());
            try (ActivityScenario<MainActivity> scenario = ActivityScenario.launch(MainActivity.class)) {
                awaitUi(scenario, "HTTP error screen", activity -> {
                    TextView message = activity.findViewById(R.id.error_message);
                    return message.isShown() && activity.getString(R.string.server_response_failed)
                            .contentEquals(message.getText());
                });
                available.set(true);
                scenario.onActivity(activity -> activity.findViewById(R.id.retry).performClick());
                site.awaitHostedSession();
                awaitUi(scenario, "successful retry", activity -> hasTitle(activity, "ready"));
                scenario.onActivity(activity -> webView(activity).evaluateJavascript(
                        "fetch('http://" + foreign.address() + "/').then(r => {document.title = r.status == 403 ?"
                                + " 'blocked' : 'unexpected'}).catch(() => {document.title = 'blocked'});", null));
                awaitUi(scenario, "blocked off-site request", activity -> hasTitle(activity, "blocked"));
                assertEquals(0, foreign.connectionCount());
            }
        } finally {
            settings.edit().putString(MainActivity.SERVER, previousOrigin).putString(MainActivity.PROXY, previousProxy).commit();
        }
    }

    private static void awaitProxyError(ActivityScenario<MainActivity> scenario) {
        awaitUi(scenario, "the connection error for a failed SOCKS request", activity -> {
            TextView error = activity.findViewById(R.id.error_message);
            return error.isShown() && activity.getString(R.string.proxy_connection_failed).contentEquals(error.getText());
        });
    }

    private static void editProxy(ActivityScenario<MainActivity> scenario, String origin, String proxy) {
        scenario.onActivity(activity -> {
            View connection = activity.findViewById(R.id.edit_connection);
            assertTrue(connection.isShown());
            connection.performClick();
            EditText server = activity.findViewById(R.id.server_url);
            assertEquals(origin, server.getText().toString());
            ((EditText) activity.findViewById(R.id.proxy_address)).setText(proxy);
            activity.findViewById(R.id.connect).performClick();
        });
    }

    private static boolean hasTitle(MainActivity activity, String title) {
        WebView view = webView(activity);
        return view != null && title.equals(view.getTitle());
    }

    private static WebView webView(MainActivity activity) {
        FrameLayout browser = activity.findViewById(R.id.browser);
        return (WebView) browser.getChildAt(0);
    }

    private static void awaitUi(ActivityScenario<MainActivity> scenario, String description,
            Predicate<MainActivity> condition) {
        long deadline = SystemClock.elapsedRealtime() + TimeUnit.SECONDS.toMillis(WAIT_SECONDS);
        AtomicBoolean ready = new AtomicBoolean();
        while (SystemClock.elapsedRealtime() < deadline) {
            scenario.onActivity(activity -> ready.set(condition.test(activity)));
            if (ready.get()) return;
            SystemClock.sleep(100);
        }
        throw new AssertionError("Timed out waiting for " + description);
    }

    private static void receiveSocksConnect(Socket socket, int destinationPort, boolean available) throws IOException {
        DataInputStream input = new DataInputStream(socket.getInputStream());
        OutputStream output = socket.getOutputStream();
        assertEquals(5, input.readUnsignedByte());
        byte[] methods = new byte[input.readUnsignedByte()];
        input.readFully(methods);
        output.write(new byte[] {5, 0});
        assertEquals(5, input.readUnsignedByte());
        assertEquals(1, input.readUnsignedByte());
        assertEquals(0, input.readUnsignedByte());
        assertEquals("SOCKS5 should receive the destination hostname", 3, input.readUnsignedByte());
        byte[] address = new byte[input.readUnsignedByte()];
        input.readFully(address);
        assertEquals("localhost", new String(address, StandardCharsets.US_ASCII));
        assertEquals(destinationPort, input.readUnsignedShort());
        // A tunnel in this fixture only ever serves its own local HTTP responses.
        output.write(new byte[] {5, (byte) (available ? 0 : 4), 0, 1, 0, 0, 0, 0, 0, 0});
    }

    private record Request(String method, String path, Map<String, String> headers) {}

    private static final class Site {
        private final String response;
        private final BlockingQueue<Request> requests = new LinkedBlockingQueue<>();

        Site(String response) {
            this.response = response;
        }

        private Request firstPage;

        void awaitHostedSession() throws InterruptedException {
            firstPage = awaitRequest("/");
            assertEquals("GET", firstPage.method());
            assertEquals("GET", awaitRequest("/app.js").method());
            Request session = awaitRequest("/api/v1/status");
            assertEquals("GET", session.method());
            String cookies = session.headers().get("cookie");
            assertNotNull("The session request needs the hosted page's session cookie", cookies);
            assertTrue(cookies.contains(SESSION));
        }

        private Request awaitRequest(String path) throws InterruptedException {
            long deadline = SystemClock.elapsedRealtime() + TimeUnit.SECONDS.toMillis(WAIT_SECONDS);
            while (SystemClock.elapsedRealtime() < deadline) {
                long remaining = deadline - SystemClock.elapsedRealtime();
                Request request = requests.poll(remaining, TimeUnit.MILLISECONDS);
                if (request == null) break;
                if (path.equals(request.path())) return request;
            }
            throw new AssertionError("The " + response + " site did not receive " + path);
        }

        void serve(Socket socket) throws IOException {
            InputStream input = socket.getInputStream();
            BufferedReader reader = new BufferedReader(new InputStreamReader(input, StandardCharsets.US_ASCII));
            String firstLine = reader.readLine();
            if (firstLine == null) return;
            String[] parts = firstLine.split(" ", 3);
            Map<String, String> headers = new HashMap<>();
            String line;
            while ((line = reader.readLine()) != null && !line.isEmpty()) {
                int separator = line.indexOf(':');
                if (separator > 0) headers.put(line.substring(0, separator).toLowerCase(Locale.ROOT),
                        line.substring(separator + 1).trim());
            }
            requests.add(new Request(parts[0], parts[1], headers));

            switch (parts[1]) {
                case "/" -> {
                    respond(socket, "200 OK", "text/html",
                            "Set-Cookie: " + SESSION + "; HttpOnly; Path=/\r\n",
                            "<!doctype html><title>Loading</title><script src='/app.js' defer></script>");
                }
                case "/app.js" -> respond(socket, "200 OK", "application/javascript", "", """
                        fetch('/api/v1/status', {method: 'GET', credentials: 'same-origin'})
                          .then(response => response.text())
                          .then(body => { document.title = body.trim(); });
                        """);
                case "/api/v1/status" -> respond(socket, "200 OK", "text/plain", "", response);
                default -> respond(socket, "404 Not Found", "text/plain", "", "");
            }
        }

        private static void respond(Socket socket, String status, String type, String extraHeaders, String body)
                throws IOException {
            byte[] payload = body.getBytes(StandardCharsets.UTF_8);
            String headers = "HTTP/1.1 " + status + "\r\nContent-Type: " + type + "\r\nCache-Control: no-store"
                    + "\r\nContent-Length: " + payload.length + "\r\nConnection: close\r\n" + extraHeaders + "\r\n";
            OutputStream output = socket.getOutputStream();
            output.write(headers.getBytes(StandardCharsets.US_ASCII));
            output.write(payload);
        }
    }

    @FunctionalInterface
    private interface SocketHandler {
        void serve(Socket socket) throws IOException;
    }

    private static final class TcpEndpoint implements AutoCloseable {
        private final ServerSocket server;
        private final Thread listener;
        private final ExecutorService handlers = Executors.newCachedThreadPool();
        private final AtomicInteger connections = new AtomicInteger();
        private final AtomicReference<AssertionError> unexpected = new AtomicReference<>();

        TcpEndpoint(SocketHandler handler) throws IOException {
            server = new ServerSocket(0, 16, InetAddress.getByName(LOOPBACK));
            listener = new Thread(() -> {
                while (!server.isClosed()) {
                    try {
                        Socket socket = server.accept();
                        connections.incrementAndGet();
                        handlers.execute(() -> {
                            try (socket) {
                                socket.setSoTimeout(10_000);
                                handler.serve(socket);
                            } catch (IOException ignored) {
                                // Chromium can open speculative connections and close them unused.
                            } catch (AssertionError failure) {
                                unexpected.compareAndSet(null, failure);
                            }
                        });
                    } catch (IOException stopped) {
                        if (!server.isClosed()) unexpected.compareAndSet(null, new AssertionError(stopped));
                        return;
                    }
                }
            }, "monitor-test-loopback");
            listener.start();
        }

        int port() {
            return server.getLocalPort();
        }

        String address() {
            return LOOPBACK + ":" + port();
        }

        int connectionCount() {
            return connections.get();
        }

        @Override
        public void close() throws IOException {
            server.close();
            try {
                listener.join();
            } catch (InterruptedException interrupted) {
                Thread.currentThread().interrupt();
                throw new IOException("Fixture cleanup interrupted", interrupted);
            } finally {
                handlers.shutdownNow();
            }
            AssertionError failure = unexpected.get();
            if (failure != null) throw failure;
        }
    }
}

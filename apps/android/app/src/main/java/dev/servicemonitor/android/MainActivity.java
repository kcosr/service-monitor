package dev.servicemonitor.android;

import android.content.Intent;
import android.content.SharedPreferences;
import android.graphics.Bitmap;
import android.net.http.SslError;
import android.os.Bundle;
import android.view.View;
import android.view.inputmethod.InputMethodManager;
import android.webkit.CookieManager;
import android.webkit.RenderProcessGoneDetail;
import android.webkit.SslErrorHandler;
import android.webkit.WebResourceError;
import android.webkit.WebResourceRequest;
import android.webkit.WebResourceResponse;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.EditText;
import android.widget.FrameLayout;
import android.widget.TextView;

import androidx.activity.ComponentActivity;
import androidx.activity.EdgeToEdge;
import androidx.activity.OnBackPressedCallback;
import androidx.core.graphics.Insets;
import androidx.core.view.ViewCompat;
import androidx.core.view.WindowInsetsCompat;
import androidx.webkit.ProxyConfig;
import androidx.webkit.ProxyController;
import androidx.webkit.WebViewFeature;

import java.io.ByteArrayInputStream;
import java.net.URI;

public final class MainActivity extends ComponentActivity {
    static final String ACTION_EDIT_CONNECTION = "dev.servicemonitor.android.ACTION_EDIT_CONNECTION";
    static final String PREFERENCES = "monitor_connection";
    static final String SERVER = "origin";
    static final String PROXY = "socks_proxy";
    private static final String EDITING = "editingConnection";
    private final OnBackPressedCallback back = new OnBackPressedCallback(false) {
        @Override
        public void handleOnBackPressed() {
            closeEditor();
        }
    };

    private FrameLayout browser;
    private EditText serverField;
    private EditText proxyField;
    private WebView webView;
    private ConnectionSettings connection;
    private boolean editing;
    private boolean loading;
    private int connectionAttempt;
    private int error;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        EdgeToEdge.enable(this);
        setContentView(R.layout.activity_main);
        browser = findViewById(R.id.browser);
        serverField = findViewById(R.id.server_url);
        proxyField = findViewById(R.id.proxy_address);
        applyInsets();

        findViewById(R.id.edit_connection).setOnClickListener(view -> editConnection());
        findViewById(R.id.cancel_connection).setOnClickListener(view -> closeEditor());
        findViewById(R.id.connect).setOnClickListener(view -> saveConnection());
        findViewById(R.id.retry).setOnClickListener(view -> connect());
        getOnBackPressedDispatcher().addCallback(this, back);

        connection = readConnection();
        if (savedInstanceState != null && savedInstanceState.getBoolean(EDITING)) {
            editing = true;
            render();
        } else if (connection == null || (savedInstanceState == null && isEditConnectionIntent(getIntent()))) {
            editConnection();
        } else {
            connect();
        }
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        // Handle this launcher action once. Keep the original intent for recreation.
        if (isEditConnectionIntent(intent)) editConnection();
    }

    private static boolean isEditConnectionIntent(Intent intent) {
        return intent != null && ACTION_EDIT_CONNECTION.equals(intent.getAction());
    }

    private void applyInsets() {
        View screen = findViewById(R.id.screen);
        ViewCompat.setOnApplyWindowInsetsListener(screen, (view, insets) -> {
            Insets padding = insets.getInsets(WindowInsetsCompat.Type.systemBars()
                    | WindowInsetsCompat.Type.displayCutout() | WindowInsetsCompat.Type.ime());
            view.setPadding(padding.left, padding.top, padding.right, padding.bottom);
            return insets.inset(padding.left, padding.top, padding.right, padding.bottom);
        });
        ViewCompat.requestApplyInsets(screen);
    }

    private ConnectionSettings readConnection() {
        SharedPreferences preferences = getSharedPreferences(PREFERENCES, MODE_PRIVATE);
        String origin = preferences.getString(SERVER, "");
        if (origin.isEmpty()) return null;
        try {
            return new ConnectionSettings(ConnectionSettings.parseOrigin(origin),
                    ConnectionSettings.parseProxy(preferences.getString(PROXY, "")));
        } catch (IllegalArgumentException invalid) {
            return null;
        }
    }

    private void editConnection() {
        if (loading && webView == null) {
            ++connectionAttempt;
            loading = false;
        }
        editing = true;
        serverField.setText(connection == null ? "" : connection.origin().toString());
        proxyField.setText(connection == null ? "" : connection.proxyAddress());
        serverField.setError(null);
        proxyField.setError(null);
        render();
    }

    private void closeEditor() {
        editing = false;
        hideKeyboard();
        if (webView == null && !loading && error == 0) connect();
        else render();
    }

    private void hideKeyboard() {
        InputMethodManager imm = getSystemService(InputMethodManager.class);
        if (imm != null) imm.hideSoftInputFromWindow(serverField.getWindowToken(), 0);
    }

    private void saveConnection() {
        final URI origin;
        try {
            origin = ConnectionSettings.parseOrigin(serverField.getText().toString());
        } catch (IllegalArgumentException invalid) {
            serverField.setError(getString(R.string.invalid_server));
            serverField.requestFocus();
            return;
        }
        final URI proxy;
        try {
            proxy = ConnectionSettings.parseProxy(proxyField.getText().toString());
        } catch (IllegalArgumentException invalid) {
            proxyField.setError(getString(R.string.invalid_proxy));
            proxyField.requestFocus();
            return;
        }
        ConnectionSettings next = new ConnectionSettings(origin, proxy);
        boolean changed = !next.equals(connection);
        hideKeyboard();
        if (changed) {
            // The same host can be a different server via a different tunnel.
            // Remove cookies before the first request on the new route.
            destroyBrowser();
            int attempt = ++connectionAttempt;
            editing = false;
            error = 0;
            loading = true;
            render();
            CookieManager.getInstance().removeAllCookies(removed -> {
                if (!current(attempt)) return;
                // Persist only after clearing the old route's cookies, even if the
                // process is interrupted while WebView updates its cookie store.
                CookieManager.getInstance().flush();
                connection = next;
                getSharedPreferences(PREFERENCES, MODE_PRIVATE).edit()
                        .putString(SERVER, origin.toString()).putString(PROXY, next.proxyAddress()).apply();
                connect();
            });
        } else {
            connect();
        }
    }

    private boolean current(int attempt) {
        return attempt == connectionAttempt && !isFinishing() && !isDestroyed();
    }

    private void connect() {
        destroyBrowser();
        editing = false;
        error = 0;
        loading = true;
        render();

        int attempt = ++connectionAttempt;
        ConnectionSettings requested = connection;
        Runnable ready = () -> {
            if (current(attempt)) openBrowser(requested);
        };
        if (WebViewFeature.isFeatureSupported(WebViewFeature.PROXY_OVERRIDE)) {
            ProxyController controller = ProxyController.getInstance();
            try {
                // The callback runs after WebView updates its network context.
                if (requested.proxy() == null) {
                    controller.clearProxyOverride(getMainExecutor(), ready);
                } else {
                    ProxyConfig proxy = new ProxyConfig.Builder()
                            .addProxyRule(requested.proxy().toString())
                            .removeImplicitRules()
                            .build();
                    controller.setProxyOverride(proxy, getMainExecutor(), ready);
                }
            } catch (IllegalArgumentException | UnsupportedOperationException invalid) {
                fail(R.string.proxy_apply_failed);
            }
        } else if (requested.proxy() == null) {
            ready.run();
        } else {
            fail(R.string.proxy_unavailable);
        }
    }

    @android.annotation.SuppressLint("SetJavaScriptEnabled")
    private void openBrowser(ConnectionSettings settings) {
        WebView view = new WebView(this);
        webView = view;
        view.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO_EXCLUDE_DESCENDANTS);
        view.setSaveEnabled(false);
        WebSettings web = view.getSettings();
        // The embedded dashboard is a React application. No native interface is exposed.
        web.setJavaScriptEnabled(true);
        web.setAllowFileAccess(false);
        web.setAllowContentAccess(false);
        web.setMixedContentMode(WebSettings.MIXED_CONTENT_NEVER_ALLOW);
        web.setSupportMultipleWindows(true); // No WebChromeClient to create popup windows.
        CookieManager.getInstance().setAcceptThirdPartyCookies(view, false);
        view.setWebViewClient(new WebViewClient() {
            private boolean allowed(String url) {
                return settings.sameOrigin(ConnectionSettings.webOrigin(url));
            }

            @Override
            public boolean shouldOverrideUrlLoading(WebView source, WebResourceRequest request) {
                if (source != webView) return true;
                if (allowed(request.getUrl().toString())) return false;
                if (request.isForMainFrame() && request.isRedirect()) fail(R.string.navigation_blocked);
                return true;
            }

            @Override
            public WebResourceResponse shouldInterceptRequest(WebView source, WebResourceRequest request) {
                if (allowed(request.getUrl().toString())) return null;
                return new WebResourceResponse("text/plain", "UTF-8", 403, "Blocked",
                        null, new ByteArrayInputStream(new byte[0]));
            }

            @Override
            public void onPageStarted(WebView source, String url, Bitmap favicon) {
                if (source != webView) return;
                if (!allowed(url)) {
                    fail(R.string.navigation_blocked);
                    return;
                }
                loading = true;
                render();
            }

            @Override
            public void onPageFinished(WebView source, String url) {
                if (source != webView) return;
                loading = false;
                render();
            }

            @Override
            public void onReceivedSslError(WebView source, SslErrorHandler handler, SslError problem) {
                handler.cancel();
                if (source == webView) fail(R.string.certificate_error);
            }

            @Override
            public void onReceivedError(WebView source, WebResourceRequest request, WebResourceError problem) {
                if (source == webView && request.isForMainFrame()) {
                    fail(settings.proxy() == null ? R.string.connection_failed : R.string.proxy_connection_failed);
                }
            }

            @Override
            public void onReceivedHttpError(WebView source, WebResourceRequest request, WebResourceResponse response) {
                // An API 401 belongs to the dashboard sign-in UI.
                if (source == webView && request.isForMainFrame()) fail(R.string.server_response_failed);
            }

            @Override
            public boolean onRenderProcessGone(WebView source, RenderProcessGoneDetail detail) {
                if (source == webView) fail(R.string.webview_failed);
                return true;
            }
        });
        browser.addView(view, new FrameLayout.LayoutParams(-1, -1));
        render();
        view.loadUrl(settings.dashboardUrl());
    }

    private void fail(int message) {
        destroyBrowser();
        error = message;
        loading = false;
        render();
    }

    private void destroyBrowser() {
        if (webView == null) return;
        WebView previous = webView;
        webView = null;
        browser.removeView(previous);
        previous.destroy();
    }

    private void render() {
        findViewById(R.id.cancel_connection).setVisibility(connection == null ? View.GONE : View.VISIBLE);
        findViewById(R.id.connection_form).setVisibility(editing ? View.VISIBLE : View.GONE);
        findViewById(R.id.connection_error).setVisibility(!editing && error != 0 ? View.VISIBLE : View.GONE);
        findViewById(R.id.loading).setVisibility(!editing && loading ? View.VISIBLE : View.GONE);
        browser.setVisibility(!editing && webView != null ? View.VISIBLE : View.GONE);
        if (error != 0) {
            ((TextView) findViewById(R.id.error_message)).setText(error);
            ((TextView) findViewById(R.id.error_server)).setText(connection.origin().toString());
        }
        back.setEnabled(editing && connection != null);
    }

    @Override
    protected void onSaveInstanceState(Bundle outState) {
        super.onSaveInstanceState(outState);
        outState.putBoolean(EDITING, editing);
    }

    @Override
    protected void onStop() {
        if (webView != null) CookieManager.getInstance().flush();
        super.onStop();
    }

    @Override
    protected void onDestroy() {
        destroyBrowser();
        super.onDestroy();
    }
}

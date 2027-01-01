package dev.servicemonitor.android;

import java.net.URI;
import java.util.Locale;
import java.util.regex.Pattern;

record ConnectionSettings(URI origin, URI proxy) {
    private static final Pattern WEB_ORIGIN = Pattern.compile("^https?://[^/?#]+", Pattern.CASE_INSENSITIVE);

    static URI parseOrigin(String input) {
        URI uri = URI.create(input.trim());
        String path = uri.getRawPath();
        if (!isWebAddress(uri) || uri.getRawQuery() != null || uri.getRawFragment() != null
                || !(path.isEmpty() || path.equals("/"))
                || (isScheme(uri, "http") && !isLoopback(uri.getHost()))) {
            throw new IllegalArgumentException("Invalid monitor origin");
        }
        return URI.create(canonicalOrigin(uri));
    }

    static URI parseProxy(String input) {
        String address = input.trim();
        if (address.isEmpty()) return null;
        URI uri = URI.create("socks://" + address);
        if (!hasHostAndPort(uri) || !uri.getRawPath().isEmpty()
                || uri.getRawQuery() != null || uri.getRawFragment() != null) {
            throw new IllegalArgumentException("Invalid SOCKS5 address");
        }
        int port = uri.getPort() == -1 ? 1080 : uri.getPort();
        return URI.create("socks://" + uri.getHost().toLowerCase(Locale.ROOT) + ":" + port);
    }

    String proxyAddress() {
        return proxy == null ? "" : proxy.getRawAuthority();
    }

    String dashboardUrl() {
        return origin + "/";
    }

    static URI webOrigin(String url) {
        if (url == null) return null;
        // WebView's path, query and fragment follow browser URL syntax. Only parse the authority here.
        var match = WEB_ORIGIN.matcher(url);
        if (!match.find()) return null;
        try {
            URI address = URI.create(match.group());
            return isWebAddress(address) ? address : null;
        } catch (IllegalArgumentException invalid) {
            return null;
        }
    }

    boolean sameOrigin(URI uri) {
        return isWebAddress(uri) && isScheme(uri, origin.getScheme())
                && uri.getHost().equalsIgnoreCase(origin.getHost())
                && effectivePort(uri) == effectivePort(origin);
    }

    private static String canonicalOrigin(URI uri) {
        String scheme = uri.getScheme().toLowerCase(Locale.ROOT);
        int port = effectivePort(uri);
        return scheme + "://" + uri.getHost().toLowerCase(Locale.ROOT)
                + (port == defaultPort(uri) ? "" : ":" + port);
    }

    private static boolean isWebAddress(URI uri) {
        return uri != null && (isScheme(uri, "https") || isScheme(uri, "http")) && hasHostAndPort(uri);
    }

    private static boolean hasHostAndPort(URI uri) {
        return uri.getHost() != null && !uri.getHost().contains("%") && uri.getUserInfo() == null
                && !uri.getRawAuthority().endsWith(":") && uri.getPort() != 0 && uri.getPort() <= 65535;
    }

    private static boolean isScheme(URI uri, String scheme) {
        return scheme.equalsIgnoreCase(uri.getScheme());
    }

    private static boolean isLoopback(String host) {
        return "localhost".equalsIgnoreCase(host) || "127.0.0.1".equals(host) || "[::1]".equals(host);
    }

    private static int effectivePort(URI uri) {
        return uri.getPort() == -1 ? defaultPort(uri) : uri.getPort();
    }

    private static int defaultPort(URI uri) {
        return isScheme(uri, "https") ? 443 : 80;
    }
}

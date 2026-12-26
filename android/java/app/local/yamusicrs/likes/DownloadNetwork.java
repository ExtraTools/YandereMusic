package app.local.yamusicrs.likes;

import android.content.Context;
import android.net.ConnectivityManager;
import android.net.LinkAddress;
import android.net.LinkProperties;
import android.net.Network;
import android.net.NetworkCapabilities;
import java.net.Inet4Address;
import java.net.InetAddress;

/** Подписка существует только у активной очереди. Не меняет сеть плеера
 * и других запросов процесса. Android упорядочивает события одного callback. */
public final class DownloadNetwork extends ConnectivityManager.NetworkCallback {
    private static DownloadNetwork current;
    private static native void changed(long job, boolean online, String wifiAddress);
    private final long job;
    private final ConnectivityManager manager;
    private Network network;
    private NetworkCapabilities caps;
    private LinkProperties links;
    private boolean blocked;

    private DownloadNetwork(Context app, long job) {
        this.job = job;
        this.manager = app.getSystemService(ConnectivityManager.class);
    }

    /** Вызывается рабочим потоком из Rust. Даже опоздавшие события помечены номером партии. */
    public static synchronized boolean watch(Context app, long job, boolean enable) {
        if (current != null) {
            if (!enable && current.job != job) return true;
            try { current.manager.unregisterNetworkCallback(current); }
            catch (RuntimeException ignored) {}
            current = null;
        }
        if (!enable) return true;
        DownloadNetwork next = new DownloadNetwork(app.getApplicationContext(), job);
        try {
            // Без сети система не обязана присылать onLost. При уже активной
            // сети ждём начальные события, не показывая фиктивный обрыв.
            if (next.manager.getActiveNetwork() == null) changed(job, false, "");
            next.manager.registerDefaultNetworkCallback(next);
            current = next;
            return true;
        } catch (RuntimeException denied) {
            return false;
        }
    }

    @Override public void onAvailable(Network n) {
        if (network != null && !n.equals(network)) changed(job, false, "");
        network = n;
        blocked = false;
        links = null;
        caps = null;
    }

    @Override public void onLost(Network n) {
        if (!n.equals(network)) return;
        network = null;
        changed(job, false, "");
    }

    @Override public void onCapabilitiesChanged(Network n, NetworkCapabilities c) {
        if (!n.equals(network)) return;
        caps = c;
        publish();
    }

    @Override public void onLinkPropertiesChanged(Network n, LinkProperties p) {
        if (!n.equals(network)) return;
        links = p;
        publish();
    }

    @Override public void onBlockedStatusChanged(Network n, boolean value) {
        if (!n.equals(network)) return;
        blocked = value;
        publish();
    }

    private void publish() {
        boolean online = !blocked && caps != null
                && caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
                && caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED);
        String address = "";
        if (online && links != null && caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI)
                && !caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR)) {
            for (LinkAddress local : links.getLinkAddresses()) {
                InetAddress ip = local.getAddress();
                if (ip.isLoopbackAddress() || ip.isLinkLocalAddress() || ip.isAnyLocalAddress()) continue;
                address = ip.getHostAddress();
                if (ip instanceof Inet4Address) break;
            }
        }
        changed(job, online, address);
    }
}

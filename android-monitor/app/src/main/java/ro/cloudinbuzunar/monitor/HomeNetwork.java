package ro.cloudinbuzunar.monitor;

import android.content.Context;
import android.net.ConnectivityManager;
import android.net.LinkAddress;
import android.net.LinkProperties;
import android.net.Network;
import android.net.NetworkCapabilities;

import java.net.Inet6Address;
import java.net.InetAddress;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;

/**
 * Recunoaște Wi-Fi-ul de acasă fără permisiunea de locație: telefonul are acolo o adresă IPv6
 * cu același prefix (/64) ca serverul. Prefixul curent vine odată cu fiecare mesaj.
 */
final class HomeNetwork {
    private HomeNetwork() {}

    static boolean isHome(Context context) {
        String prefix = PushStore.home(context);
        ConnectivityManager manager =
            context.getSystemService(ConnectivityManager.class);

        if (prefix == null || manager == null) {
            return false;
        }

        List<InetAddress> addresses = new ArrayList<>();

        for (Network network : manager.getAllNetworks()) {
            NetworkCapabilities capabilities =
                manager.getNetworkCapabilities(network);
            LinkProperties properties = manager.getLinkProperties(network);

            if (
                capabilities == null
                || properties == null
                || !capabilities.hasTransport(
                    NetworkCapabilities.TRANSPORT_WIFI
                )
                || capabilities.hasTransport(NetworkCapabilities.TRANSPORT_VPN)
            ) {
                continue;
            }

            for (LinkAddress address : properties.getLinkAddresses()) {
                addresses.add(address.getAddress());
            }
        }

        return matches(prefix, addresses);
    }

    static boolean matches(String prefix, List<InetAddress> addresses) {
        for (InetAddress address : addresses) {
            if (!(address instanceof Inet6Address)) {
                continue;
            }

            byte[] bytes = address.getAddress();
            StringBuilder own = new StringBuilder();

            for (int index = 0; index < 8; index += 2) {
                own.append(index == 0 ? "" : ":").append(
                    Integer.toHexString(
                        (bytes[index] & 0xff) << 8 | bytes[index + 1] & 0xff
                    )
                );
            }

            if (own.toString().equals(prefix.toLowerCase(Locale.ROOT))) {
                return true;
            }
        }

        return false;
    }
}

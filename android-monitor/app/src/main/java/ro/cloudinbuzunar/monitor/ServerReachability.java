package ro.cloudinbuzunar.monitor;

import android.content.Context;
import android.net.ConnectivityManager;
import android.net.Network;
import android.net.NetworkCapabilities;

import java.net.URI;
import java.util.Locale;

/**
 * Decide dacă are rost să verificăm serverul acum.
 *
 * O adresă Tailscale (100.64.0.0/10 sau *.ts.net) se poate atinge doar cu VPN-ul pornit, iar o
 * adresă din rețeaua de acasă doar prin Wi-Fi sau VPN. Când rețeaua telefonului nu permite
 * accesul, verificarea se pune pe pauză în loc să fie numărată ca eșec și să trimită alerte
 * „server indisponibil”.
 */
final class ServerReachability {
    enum Kind { TAILSCALE, PRIVATE, PUBLIC }

    private ServerReachability() {
    }

    static Kind classify(String serverUrl) {
        String host;

        try {
            host = URI.create(serverUrl.trim()).getHost();
        } catch (IllegalArgumentException error) {
            return Kind.PUBLIC;
        }

        if (host == null) {
            return Kind.PUBLIC;
        }

        host = host.toLowerCase(Locale.ROOT);

        if (host.endsWith(".ts.net")) {
            return Kind.TAILSCALE;
        }

        int[] octets = ipv4(host);

        if (octets == null) {
            return Kind.PUBLIC;
        }

        if (octets[0] == 100 && octets[1] >= 64 && octets[1] <= 127) {
            return Kind.TAILSCALE;
        }

        boolean privateRange = octets[0] == 10
            || (octets[0] == 172 && octets[1] >= 16 && octets[1] <= 31)
            || (octets[0] == 192 && octets[1] == 168);
        return privateRange ? Kind.PRIVATE : Kind.PUBLIC;
    }

    /** Mesajul de pauză, sau `null` dacă serverul poate fi verificat. */
    static String pauseReason(Kind kind, boolean vpn, boolean wifi) {
        if (kind == Kind.TAILSCALE && !vpn) {
            return Say.in("Tailscale is off · checks are paused", "Tailscale este oprit · verificările sunt în pauză");
        }

        if (kind == Kind.PRIVATE && !vpn && !wifi) {
            return Say.in("You are not on the home network · checks are paused", "Nu ești în rețeaua de acasă · verificările sunt în pauză");
        }

        return null;
    }

    static String pauseReason(Context context, String serverUrl) {
        Kind kind = classify(serverUrl);

        if (kind == Kind.PUBLIC) {
            return null;
        }

        ConnectivityManager manager = context.getSystemService(ConnectivityManager.class);
        boolean vpn = false;
        boolean wifi = false;

        if (manager != null) {
            for (Network network : manager.getAllNetworks()) {
                NetworkCapabilities capabilities = manager.getNetworkCapabilities(network);

                if (capabilities == null) {
                    continue;
                }

                vpn |= capabilities.hasTransport(NetworkCapabilities.TRANSPORT_VPN);
                wifi |= capabilities.hasTransport(NetworkCapabilities.TRANSPORT_WIFI);
            }
        } else {
            // Fără informații despre rețea, verificarea continuă ca înainte.
            return null;
        }

        return pauseReason(kind, vpn, wifi);
    }

    private static int[] ipv4(String host) {
        String[] parts = host.split("\\.");

        if (parts.length != 4) {
            return null;
        }

        int[] octets = new int[4];

        for (int index = 0; index < 4; index++) {
            if (parts[index].isEmpty() || parts[index].length() > 3) {
                return null;
            }

            for (char character : parts[index].toCharArray()) {
                if (character < '0' || character > '9') {
                    return null;
                }
            }

            octets[index] = Integer.parseInt(parts[index]);

            if (octets[index] > 255) {
                return null;
            }
        }

        return octets;
    }
}

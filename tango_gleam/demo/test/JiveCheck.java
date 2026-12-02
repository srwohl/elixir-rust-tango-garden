import fr.esrf.Tango.DevFailed;
import fr.esrf.TangoApi.DeviceProxy;
import java.net.URI;

/** Exercise the Tango client calls Jive uses when it opens a device. */
class JiveCheck {
    public static void main(String[] args) throws Exception {
        try {
            check("test/gleam/counter", args[0]);
            check("sys/tg_test/1", args[0]);
            var test = new DeviceProxy("sys/tg_test/1");
            if (test.read_attribute("float_scalar").extractFloat() != 1.5f) {
                throw new IllegalStateException("Jive client did not see the Gleam write");
            }
            System.out.println("Jive client device info, polling status, and readback checks passed.");
        } catch (DevFailed error) {
            for (var item : error.errors) {
                System.err.printf("%s: %s (%s)%n", item.reason, item.desc, item.origin);
            }
            System.exit(1);
        }
        System.exit(0); // The Tango ORB may own background threads.
    }

    private static void check(String name, String serverId) throws DevFailed {
        var device = new DeviceProxy(name);
        device.get_info();
        var admin = device.adm_name();
        var adminName = admin.startsWith("tango://")
                ? URI.create(admin).getPath().substring(1) : admin;
        if (!adminName.equalsIgnoreCase("dserver/" + serverId)) {
            throw new IllegalStateException("Unexpected administration name: " + admin);
        }
        if (device.polling_status().length != 0) {
            throw new IllegalStateException("The demos have no polling configured");
        }
        device.command_list_query();
        device.get_attribute_info_ex();
    }
}

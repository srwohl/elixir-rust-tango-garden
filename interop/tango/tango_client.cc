// omniORB C++ client built from the FULL tango.idl, calling a Tango `Device`
// served by Erlang orber. Exercises a string attribute, a Tango enum attribute,
// and a void operation -- the interop proof for the real Tango IDL.
#include "tango.hh"
#include <fstream>
#include <sstream>
#include <iostream>
#include <string>

static std::string trim(const std::string& s) {
    size_t a = s.find_first_not_of(" \t\r\n");
    size_t b = s.find_last_not_of(" \t\r\n");
    return a == std::string::npos ? "" : s.substr(a, b - a + 1);
}

static const char* stateName(Tango::DevState s) {
    static const char* n[] = {"ON","OFF","CLOSE","OPEN","INSERT","EXTRACT",
        "MOVING","STANDBY","FAULT","INIT","RUNNING","ALARM","DISABLE","UNKNOWN"};
    int i = (int)s;
    return (i >= 0 && i < 14) ? n[i] : "?";
}

int main(int argc, char** argv) {
    if (argc < 2) { std::cerr << "usage: tango_client <ior-file>\n"; return 1; }
    CORBA::ORB_var orb = CORBA::ORB_init(argc, argv);
    std::ifstream f(argv[1]); std::stringstream ss; ss << f.rdbuf();
    std::string ior = trim(ss.str());

    try {
        CORBA::Object_var obj = orb->string_to_object(ior.c_str());
        Tango::Device_var dev = Tango::Device::_narrow(obj);
        if (CORBA::is_nil(dev)) { std::cerr << "FAIL: _narrow to Tango::Device nil\n"; return 2; }

        CORBA::String_var name = dev->name();        // readonly attribute string
        Tango::DevState st     = dev->state();        // readonly attribute DevState
        dev->ping();                                  // void ping() raises(DevFailed)

        std::cout << "Device.name()  = " << name << "\n";
        std::cout << "Device.state() = " << stateName(st) << " (" << (int)st << ")\n";
        std::cout << "Device.ping()  = ok\n";

        bool ok = std::string(name) == "tango-elixir-test-device" && st == Tango::ON;
        std::cout << (ok ? "TANGO INTEROP OK" : "TANGO INTEROP MISMATCH") << "\n";
        orb->destroy();
        return ok ? 0 : 3;
    } catch (const CORBA::Exception& e) {
        std::cerr << "CORBA EXCEPTION: " << e._name() << "\n";
        return 4;
    }
}

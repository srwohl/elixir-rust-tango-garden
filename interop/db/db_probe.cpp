// Probe the REAL Tango Database device via its corbaloc, with omniORB.
// Confirms the live cppTango server responds and dumps its IOR for our parser.
#include "tango.hh"
#include <iostream>
int main(int argc, char** argv) {
    CORBA::ORB_var orb = CORBA::ORB_init(argc, argv);
    const char* loc = (argc > 1) ? argv[1]
                                  : "corbaloc:iiop:192.168.1.48:10000/database";
    try {
        CORBA::Object_var obj = orb->string_to_object(loc);
        Tango::Device_var dev = Tango::Device::_narrow(obj);
        if (CORBA::is_nil(dev)) { std::cerr << "FAIL narrow nil\n"; return 2; }
        CORBA::String_var name = dev->name();
        Tango::DevState st = dev->state();
        dev->ping();
        std::cout << "DB name()  = " << name << "\n";
        std::cout << "DB state() = " << (int)st << "\n";
        std::cout << "DB ping()  = ok\n";
        CORBA::String_var ior = orb->object_to_string(obj);
        std::cout << "IOR=" << ior << "\n";
        orb->destroy();
        return 0;
    } catch (const CORBA::Exception& e) {
        std::cerr << "CORBA EXCEPTION: " << e._name() << "\n";
        return 4;
    }
}

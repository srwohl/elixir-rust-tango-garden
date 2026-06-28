// omniORB C++ client for the DemoEcho::Echo interface.
// Reads a stringified IOR from argv[1], narrows, calls echoString, prints reply.
// This is the interop proof: omniORB (cppTango's ORB) -> Erlang orber server.
#include "Echo.hh"
#include <fstream>
#include <sstream>
#include <iostream>
#include <string>

static std::string trim(const std::string& s) {
    size_t a = s.find_first_not_of(" \t\r\n");
    size_t b = s.find_last_not_of(" \t\r\n");
    return a == std::string::npos ? "" : s.substr(a, b - a + 1);
}

int main(int argc, char** argv) {
    if (argc < 2) { std::cerr << "usage: echo_client <ior-file> [msg]\n"; return 1; }
    CORBA::ORB_var orb = CORBA::ORB_init(argc, argv);

    std::ifstream f(argv[1]);
    std::stringstream ss; ss << f.rdbuf();
    std::string ior = trim(ss.str());
    const char* msg = (argc > 2) ? argv[2] : "hello-from-omniORB";

    try {
        CORBA::Object_var obj = orb->string_to_object(ior.c_str());
        DemoEcho::Echo_var echo = DemoEcho::Echo::_narrow(obj);
        if (CORBA::is_nil(echo)) { std::cerr << "FAIL: _narrow returned nil\n"; return 2; }
        CORBA::String_var reply = echo->echoString(msg);
        std::cout << "SENT:  " << msg << "\n";
        std::cout << "REPLY: " << reply << "\n";
        bool ok = std::string(reply) == std::string(msg);
        std::cout << (ok ? "INTEROP OK" : "INTEROP MISMATCH") << "\n";
        orb->destroy();
        return ok ? 0 : 3;
    } catch (const CORBA::Exception& e) {
        std::cerr << "CORBA EXCEPTION: " << e._name() << "\n";
        return 4;
    }
}

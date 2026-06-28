// libzmq SUB peer that consumes a Tango-style ZMQ event from the BEAM publisher.
// Receives the multipart [topic, endian, CDR(ZmqCallInfo)], decodes the CDR with
// REAL omniORB, and verifies the fields. Proves BEAM->omniORB ZMQ event interop:
//   (a) chumak (ZMTP) <-> libzmq transport, (b) CDR byte-compatibility.
#include "tango.hh"
#include <zmq.hpp>
#include <iostream>
#include <vector>
#include <string>

int main(int argc, char** argv) {
    CORBA::ORB_var orb = CORBA::ORB_init(argc, argv);   // codeset init
    std::string endpoint = (argc > 1) ? argv[1] : "tcp://127.0.0.1:5563";
    std::string topic    = (argc > 2) ? argv[2] : "tango-evt";

    zmq::context_t ctx(1);
    zmq::socket_t sub(ctx, zmq::socket_type::sub);
    sub.connect(endpoint);
    sub.set(zmq::sockopt::subscribe, topic);
    std::cerr << "SUB connected " << endpoint << " topic='" << topic << "'\n";

    // receive one multipart message
    std::vector<zmq::message_t> frames;
    for (;;) {
        zmq::message_t m;
        (void) sub.recv(m, zmq::recv_flags::none);
        frames.push_back(std::move(m));
        if (!sub.get(zmq::sockopt::rcvmore)) break;
    }
    std::cout << "got " << frames.size() << " frames\n";
    if (frames.size() != 3) { std::cerr << "FAIL: expected 3 frames\n"; return 2; }

    std::string topicGot((char*)frames[0].data(), frames[0].size());
    unsigned char endian = *(unsigned char*)frames[1].data();
    std::cout << "  frame0 topic  = " << topicGot << "\n";
    std::cout << "  frame1 endian = " << (int)endian << " (1=little)\n";
    std::cout << "  frame2 cdrlen = " << frames[2].size() << "\n";

    // Decode frame 2 with omniORB's CDR. x86 + endian==1 => same byte order, no swap.
    cdrMemoryStream cdr(frames[2].data(), frames[2].size());
    Tango::ZmqCallInfo ci;
    try {
        ci <<= cdr;
    } catch (const CORBA::Exception& e) {
        std::cerr << "FAIL: CDR decode threw " << e._name() << "\n";
        return 3;
    }

    std::string method((const char*)ci.method_name);
    std::string oid;
    for (CORBA::ULong i = 0; i < ci.oid.length(); i++) oid += (char)ci.oid[i];
    std::cout << "  ZmqCallInfo.version        = " << ci.version << "\n";
    std::cout << "  ZmqCallInfo.ctr            = " << ci.ctr << "\n";
    std::cout << "  ZmqCallInfo.method_name    = " << method << "\n";
    std::cout << "  ZmqCallInfo.oid            = " << oid << "\n";
    std::cout << "  ZmqCallInfo.call_is_except = " << (ci.call_is_except ? "true":"false") << "\n";

    bool ok = ci.version == 1 && ci.ctr == 42 && method == "ping"
              && oid == "ab" && !ci.call_is_except;
    std::cout << (ok ? "ZMQ EVENT INTEROP OK" : "ZMQ EVENT INTEROP MISMATCH") << "\n";
    orb->destroy();
    return ok ? 0 : 4;
}

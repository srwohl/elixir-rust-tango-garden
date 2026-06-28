// Reference: marshal a known Tango::ZmqCallInfo with omniORB CDR and dump hex.
#include "tango.hh"
#include <cstdio>
int main(int argc, char** argv) {
    CORBA::ORB_var orb = CORBA::ORB_init(argc, argv);  // init codeset machinery
    cdrMemoryStream cdr(256, 0);
    Tango::ZmqCallInfo ci;
    ci.version = 1;
    ci.ctr = 42;
    ci.method_name = CORBA::string_dup("ping");
    ci.oid.length(2); ci.oid[0] = 'a'; ci.oid[1] = 'b';
    ci.call_is_except = false;
    ci >>= cdr;
    const unsigned char* p = (const unsigned char*) cdr.bufPtr();
    size_t n = cdr.bufSize();
    for (size_t i = 0; i < n; i++) printf("%02x", p[i]);
    printf("\n");
    fprintf(stderr, "len=%zu\n", n);
    orb->destroy();
    return 0;
}

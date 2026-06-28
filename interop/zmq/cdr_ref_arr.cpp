// omniORB reference bytes for a Tango DevVarDoubleArray {1.5, -2.0, 3.25}.
#include "tango.hh"
#include <cstdio>
int main(int argc, char** argv){
    CORBA::ORB_var orb = CORBA::ORB_init(argc, argv);
    cdrMemoryStream cdr(256, 0);
    Tango::DevVarDoubleArray a; a.length(3);
    a[0]=1.5; a[1]=-2.0; a[2]=3.25;
    a >>= cdr;
    const unsigned char* p=(const unsigned char*)cdr.bufPtr();
    size_t n=cdr.bufSize();
    for(size_t i=0;i<n;i++) printf("%02x", p[i]);
    printf("\n"); fprintf(stderr,"len=%zu\n", n);
    orb->destroy(); return 0;
}

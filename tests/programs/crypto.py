# libcrypto's hand-written assembly has its own register conventions.
import ctypes, hashlib
for n in ("md5", "sha1", "sha256", "sha512", "sha3_256", "blake2b", "blake2s", "sm3", "ripemd160"):
    print(n, hashlib.new(n, b"hello" * 500).hexdigest()[:16])
c=ctypes.CDLL("libcrypto.so.3")
c.EVP_CIPHER_CTX_new.restype=ctypes.c_void_p
for n in ("EVP_aes_128_ecb","EVP_aes_256_ecb","EVP_aes_128_cbc","EVP_camellia_128_ecb","EVP_camellia_128_cbc","EVP_aes_128_ctr","EVP_aes_128_gcm"):
    f=getattr(c,n); f.restype=ctypes.c_void_p
    r=[]
    for enc in (1,0):
        x=ctypes.c_void_p(c.EVP_CIPHER_CTX_new()); k=bytes(range(32)); d=bytes(range(160)); o=ctypes.create_string_buffer(200); l=ctypes.c_int()
        c.EVP_CipherInit_ex(x,ctypes.c_void_p(f()),None,k,k,enc); c.EVP_CIPHER_CTX_set_padding(x,0)
        c.EVP_CipherUpdate(x,o,ctypes.byref(l),d,160); r.append(o.raw[:4].hex()+" "+o.raw[128:132].hex())
    print(n,*r,flush=True)
V=ctypes.c_void_p
def f(n,*a,r=V):
    g=getattr(c,n); g.restype=r; g.argtypes=[V if not isinstance(x,int) else ctypes.c_long for x in a]; return g(*a)
c.BN_bn2hex.restype=ctypes.c_char_p
def bn(h):
    p=V(); c.BN_hex2bn(ctypes.byref(p),h.encode()); return p
ctx=V(f("BN_CTX_new"))
for bits in (512,1024,2048,1536):
    m=(1<<bits)-12345|1; a=pow(3,bits*5,m); e=(1<<bits-1)//7
    for fn in ("BN_mod_exp","BN_mod_exp_mont_consttime"):
        r=V(f("BN_new")); args=[r,bn("%x"%a),bn("%x"%e),bn("%x"%m),ctx]+([None] if "mont" in fn else [])
        getattr(c,fn)(*args); print(fn,bits,int(c.BN_bn2hex(r),16)==pow(a,e,m),flush=True)
for name,nid in (("p256",415),("p384",715),("p521",716),("secp256k1",714)):
    g=V(f("EC_GROUP_new_by_curve_name",nid)); p=V(f("EC_POINT_new",g)); q=V(f("EC_POINT_new",g)); k=bn("123456789abcdef0fedcba98765432100f1e2d3c4b5a69788796a5b4c3d2e1f")
    c.EC_POINT_mul(g,p,k,None,None,ctx); c.EC_POINT_mul(g,q,None,p,k,ctx)
    x,y=V(f("BN_new")),V(f("BN_new")); c.EC_POINT_get_affine_coordinates(g,q,x,y,ctx); print(name,c.BN_bn2hex(x).decode()[:32],c.EC_POINT_is_on_curve(g,q,ctx),flush=True)
# x25519
o=ctypes.create_string_buffer(32); l=ctypes.c_size_t(32)
c.EVP_PKEY_new_raw_private_key.restype=V; c.EVP_PKEY_new_raw_public_key.restype=V; c.EVP_PKEY_CTX_new.restype=V
for t in (1034,1035):
    n=32 if t==1034 else 56; k=V(c.EVP_PKEY_new_raw_private_key(t,None,bytes(range(n)),ctypes.c_size_t(n))); o=ctypes.create_string_buffer(56); l=ctypes.c_size_t(56)
    c.EVP_PKEY_get_raw_public_key(k,o,ctypes.byref(l)); print(t,o.raw[:l.value].hex()[:32],flush=True)

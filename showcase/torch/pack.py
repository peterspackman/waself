import sys
for f in sys.argv[1:]:
    b = open(f, 'rb').read(); sys.stdout.buffer.write(b'%d\n' % len(b) + b)

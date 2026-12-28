use strict; my %h; my $t="the quick brown fox jumps over the lazy dog the end";
$h{$_}++ for split / /,$t; print join(",",map {"$_=$h{$_}"} sort keys %h),"\n";
(my $u=$t)=~s/(\w+)/\u$1/g; print "$u\n"; printf "%.10f %s\n", atan2(1,1)*4, 2**60;
my @a=map{$_*$_}grep{$_%2}1..15; print "@a\n"; print `echo sub \$((6*7))`; eval{die "oops\n"}; print "err $@";
local $_="2026-12-26"; print "y=$1 m=$2\n" if /^(\d+)-(\d+)/; print sprintf("%b %x %e",255,255,1234.5),"\n";

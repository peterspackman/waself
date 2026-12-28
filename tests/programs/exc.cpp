#include <iostream>
#include <map>
#include <vector>
#include <string>
#include <stdexcept>
#include <algorithm>
#include <sstream>
#include <thread>
#include <mutex>
#include <condition_variable>
#include <atomic>
#include <regex>
#include <chrono>
struct G{std::string n;~G(){std::cout<<"~"<<n<<"\n";}};
int f(int n){G g{"g"+std::to_string(n)};if(n==0)throw std::runtime_error("deep");return f(n-1)+1;}
int main(){
 try{f(3);}catch(std::exception&e){std::cout<<"caught "<<e.what()<<"\n";}
 try{std::vector<int>v;v.at(3);}catch(std::out_of_range&e){std::cout<<e.what()<<"\n";}
 try{try{throw 42;}catch(...){throw;}}catch(int i){std::cout<<i<<"\n";}
 std::map<std::string,int>m;std::istringstream s("a b c a b a");std::string w;while(s>>w)m[w]++;for(auto&[k,v]:m)std::cout<<k<<v<<" ";std::cout<<"\n";
 std::mutex mu;long sum=0;std::atomic<int>a{0};std::vector<std::thread>t;
 for(int i=0;i<4;i++)t.emplace_back([&,i]{for(int k=0;k<1000;k++){std::lock_guard l(mu);sum+=i*k;a++;}});
 for(auto&x:t)x.join();std::cout<<sum<<" "<<a<<"\n";
 std::condition_variable cv;bool ready=false;std::thread c([&]{std::unique_lock l(mu);cv.wait(l,[&]{return ready;});std::cout<<"woken\n";});
 std::this_thread::sleep_for(std::chrono::milliseconds(20));{std::lock_guard l(mu);ready=true;}cv.notify_all();c.join();
 std::cout<<std::regex_replace(std::string("hello world"),std::regex("o"),"0")<<"\n";
 std::vector<double>d{3,1,2};std::sort(d.begin(),d.end());for(auto x:d)std::cout<<x<<" ";std::cout<<"\n";
}

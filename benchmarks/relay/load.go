// Go standard library only. A fixed loopback HTTP proxy and closed-loop clients.
package main

import (
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/http/httputil"
	"net/url"
	"os"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"
)

func check(err error) {
	if err != nil {
		panic(err)
	}
}
func transport(addr string) *http.Transport {
	network := "tcp"
	if strings.HasPrefix(addr, "/") {
		network = "unix"
	}
	return &http.Transport{MaxIdleConnsPerHost: 96, MaxConnsPerHost: 96,
		DialContext: func(ctx context.Context, _, _ string) (net.Conn, error) {
			return (&net.Dialer{}).DialContext(ctx, network, addr)
		}}
}
func main() {
	addr := os.Args[2]
	if os.Args[1] == "proxy" {
		target, _ := url.Parse("http://kudos.local")
		proxy := httputil.NewSingleHostReverseProxy(target)
		proxy.Transport = transport(addr)
		listener, err := net.Listen("tcp", "127.0.0.1:0")
		check(err)
		fmt.Println(listener.Addr())
		check(http.Serve(listener, proxy))
		return
	}
	kind := os.Args[3]
	n, err := strconv.Atoi(os.Args[4])
	check(err)
	duration, err := time.ParseDuration(os.Args[5])
	check(err)
	client := http.Client{Transport: transport(addr), Timeout: 8 * time.Second}
	var wg sync.WaitGroup
	ready := make(chan struct{})
	data := make([][]int64, n)
	var start, end time.Time
	for i := 0; i < n; i++ {
		wg.Add(1)
		go func(id int) {
			defer wg.Done()
			path, method, status := "/kudos/INVALID", "GET", 400
			switch kind {
			case "http":
			case "sqlite":
				path = "/user" + strconv.Itoa(id)
				status = 200
			case "read":
				path = "/kudos/seed"
				status = 200
			case "write":
				path = "/kudos/id" + strconv.Itoa(id)
				method = "POST"
				status = 200
			default:
				panic(kind)
			}
			latencies := make([]int64, 0, 65536)
			<-ready
			for count := 1; ; count++ {
				t := time.Now()
				if !t.Before(end) {
					break
				}
				req, err := http.NewRequest(method, "http://kudos.local"+path, nil)
				check(err)
				r, err := client.Do(req)
				check(err)
				b, err := io.ReadAll(r.Body)
				check(err)
				check(r.Body.Close())
				elapsed := time.Since(t)
				if r.StatusCode != status {
					panic(fmt.Sprintf("%s %d: %.150s", kind, r.StatusCode, b))
				}
				switch kind {
				case "write":
					if string(b) != fmt.Sprintf("{\"count\":%d}", count) {
						panic(string(b))
					}
				case "read":
					if string(b) != "{\"count\":1}" {
						panic(string(b))
					}
				case "sqlite":
					if !strings.Contains(string(b), fmt.Sprintf("(visit %d)", count)) {
						panic(string(b))
					}
				}
				if !t.Before(start) {
					latencies = append(latencies, elapsed.Nanoseconds())
				}
			}
			data[id] = latencies
		}(i)
	}
	start = time.Now().Add(350 * time.Millisecond)
	end = start.Add(duration)
	close(ready)
	wg.Wait()
	seconds := time.Since(start).Seconds()
	var all []int64
	for _, a := range data {
		all = append(all, a...)
	}
	slices.Sort(all)
	pct := func(p int) float64 { return float64(all[(len(all)-1)*p/100]) / 1000 }
	check(json.NewEncoder(os.Stdout).Encode(map[string]any{"kind": kind, "clients": n, "count": len(all), "seconds": seconds, "rps": float64(len(all)) / seconds, "p50_us": pct(50), "p99_us": pct(99)}))
}

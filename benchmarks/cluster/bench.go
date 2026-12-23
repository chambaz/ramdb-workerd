// The same binary supplies a counting S3 proxy and a closed-loop HTTP client.
package main

import (
	"bufio"
	"encoding/json"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/http/httputil"
	"os"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"
)

func must(e error) {
	if e != nil {
		panic(e)
	}
}
func number(s string) int { v, e := strconv.Atoi(s); must(e); return v }
func proxy() {
	var lock sync.Mutex
	counts := map[string]int64{}
	delay := time.Duration(0)
	listener, e := net.Listen("tcp", "127.0.0.1:0")
	must(e)
	upstream := &httputil.ReverseProxy{
		Director:  func(r *http.Request) { r.URL.Host = os.Args[2]; r.URL.Scheme = "http" },
		Transport: &http.Transport{MaxIdleConnsPerHost: 256, DisableCompression: true},
	}
	go http.Serve(listener, http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		lock.Lock()
		counts[r.Method]++
		if r.Method == "PUT" && strings.HasSuffix(r.URL.Path, ".snap") {
			counts["snapshot_puts"]++
			counts["snapshot_bytes"] += max(0, r.ContentLength)
		}
		if r.Method == "PUT" && strings.HasSuffix(r.URL.Path, "/HEAD") {
			counts["head_puts"]++
		}
		if r.ContentLength > 0 {
			counts["upload"] += r.ContentLength
		}
		d := delay
		lock.Unlock()
		if d > 0 {
			time.Sleep(d)
		}
		upstream.ServeHTTP(w, r)
	}))
	fmt.Println(listener.Addr())
	in := bufio.NewScanner(os.Stdin)
	for in.Scan() {
		lock.Lock()
		delay = time.Duration(number(in.Text())) * time.Millisecond
		must(json.NewEncoder(os.Stdout).Encode(counts))
		counts = map[string]int64{}
		lock.Unlock()
	}
}
func main() {
	if os.Args[1] == "proxy" {
		proxy()
		return
	}
	addr, kind := os.Args[1], os.Args[2]
	clients, keys, ms := number(os.Args[3]), number(os.Args[4]), number(os.Args[5])
	cli := http.Client{Transport: &http.Transport{MaxIdleConnsPerHost: 128}, Timeout: 30 * time.Second}
	var wg sync.WaitGroup
	var start, end time.Time
	gate := make(chan struct{})
	times := make([][]int64, clients)
	values := make([][]int, clients)
	totals := make([]int, keys)
	call := func(id int, write bool) int {
		method := "GET"
		if write {
			method = "POST"
		}
		req, e := http.NewRequest(method, "http://"+addr+"/"+kind+"-"+strconv.Itoa(id), nil)
		must(e)
		res, e := cli.Do(req)
		must(e)
		body, e := io.ReadAll(res.Body)
		must(e)
		must(res.Body.Close())
		if res.StatusCode != 200 {
			panic(fmt.Sprintf("%d %.120s", res.StatusCode, body))
		}
		var x struct{ Count *int }
		must(json.Unmarshal(body, &x))
		if x.Count == nil {
			panic("missing count")
		}
		return *x.Count
	}
	parallel := func(f func(int)) {
		for c := 0; c < clients; c++ {
			wg.Add(1)
			go func() { defer wg.Done(); f(c) }()
		}
		wg.Wait()
	}
	if ms == 0 {
		must(json.NewDecoder(os.Stdin).Decode(&totals))
		parallel(func(c int) {
			for i := c; i < keys; i += clients {
				if v := call(i, false); v != totals[i] {
					panic(fmt.Sprintf("%s-%d recovered %d want %d", kind, i, v, totals[i]))
				}
			}
		})
		return
	}
	// A negative duration is one fixed pass over the given number of keys.
	if ms < 0 {
		if keys%clients != 0 || keys == 1 {
			panic("fixed key partition")
		}
		for i := range totals {
			totals[i] = -ms - 1
		}
	} else {
		// Populate each object before timing. Each multi-key lane has a disjoint set.
		parallel(func(c int) {
			for i := c; i < keys; i += clients {
				if call(i, true) != 1 {
					panic("seed")
				}
				totals[i] = 1
			}
		})
	}
	fmt.Println("seeded")
	var token string
	_, e := fmt.Scanln(&token)
	must(e)
	if keys != 1 && keys%clients != 0 {
		panic("key partition")
	}
	for c := 0; c < clients; c++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			<-gate
			for i := 0; ; i++ {
				id := (i*clients + c) % keys
				write := kind != "read" && (kind != "mixed" || (i+c)%5 == 0)
				t := time.Now()
				if (ms > 0 && !t.Before(end)) || (ms < 0 && i == keys/clients) {
					return
				}
				v := call(id, write)
				times[c] = append(times[c], time.Since(t).Nanoseconds())
				if keys == 1 {
					values[c] = append(values[c], v)
				} else {
					if write {
						totals[id]++
					}
					if v != totals[id] {
						panic("unexpected value")
					}
				}
			}
		}()
	}
	start = time.Now()
	end = start.Add(time.Duration(ms) * time.Millisecond)
	close(gate)
	wg.Wait()
	elapsed := time.Since(start).Seconds()
	var all []int64
	var hot []int
	for c := range times {
		all = append(all, times[c]...)
		hot = append(hot, values[c]...)
	}
	if keys == 1 {
		slices.Sort(hot)
		for i, v := range hot {
			if v != i+2 {
				panic("missing or duplicate increment")
			}
		}
		totals[0] += len(hot)
	}
	slices.Sort(all)
	pct := func(p int) float64 { return float64(all[(len(all)-1)*p/100]) / 1e6 }
	writes := -keys
	if ms < 0 {
		writes = keys * (ms + 1)
	}
	for _, v := range totals {
		writes += v
	}
	must(json.NewEncoder(os.Stdout).Encode(map[string]any{
		"ops": len(all), "writes": writes, "seconds": elapsed, "rps": float64(len(all)) / elapsed,
		"p50": pct(50), "p99": pct(99), "totals": totals}))
}

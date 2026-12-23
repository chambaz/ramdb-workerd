// Closed loop. Each pitch has one scorekeeper and its own ordered stream.
package main

import (
	"bytes"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"os"
	"sort"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"time"
)

const pitches = 32
const teams = 16

type Team struct{ Wins, Draws, Losses, Scored, Conceded int }
type Board struct {
	Teams  []Team
	Latest []int
	Lsn    uint64
	Keep   int
}
type Standing struct{ Played, Points int }
type Sample struct {
	Reads, Writes         []int64
	CopyReads, CopyWrites []int64
	Plays                 [teams][]int
}
type Game struct{ Home, Away, A, B int }

func check(e error) {
	if e != nil {
		panic(e)
	}
}
func fixture(p, n int) Game {
	return Game{(p + n) % teams, (p + n + 1 + p%15) % teams, (n + p*3) % 5, (n*3 + p) % 4}
}
func score(t *Team, a, b int) {
	if a > b {
		t.Wins++
	} else if a < b {
		t.Losses++
	} else {
		t.Draws++
	}
	t.Scored += a
	t.Conceded += b
}
func verify(b Board) {
	if len(b.Teams) != teams || len(b.Latest) != pitches || b.Lsn == 0 {
		panic("invalid board")
	}
	games, w, d, l, a, c := 0, 0, 0, 0, 0, 0
	for _, n := range b.Latest {
		games += n
	}
	for _, t := range b.Teams {
		w += t.Wins
		d += t.Draws
		l += t.Losses
		a += t.Scored
		c += t.Conceded
	}
	if w != l || d+w+l != games*2 || a != c {
		panic("inconsistent standings")
	}
}
func final(client *http.Client, url string, count int) Board {
	var b Board
	request(client, url, nil, &b)
	verify(b)
	var expected [teams]Team
	for p, n := range b.Latest {
		if n != count {
			panic("missing result")
		}
		for i := 1; i <= n; i++ {
			g := fixture(p, i)
			score(&expected[g.Home], g.A, g.B)
			score(&expected[g.Away], g.B, g.A)
		}
	}
	for i, t := range expected {
		if b.Teams[i] != t {
			panic("wrong final standings")
		}
	}
	return b
}
func request(c *http.Client, url string, body []byte, out any) int64 {
	start := time.Now()
	var r *http.Response
	var e error
	if body == nil {
		r, e = c.Get(url + "/api/table")
	} else {
		r, e = c.Post(url+"/api/result", "application/json", bytes.NewReader(body))
	}
	check(e)
	raw, e := io.ReadAll(r.Body)
	check(e)
	check(r.Body.Close())
	us := time.Since(start).Microseconds()
	if r.StatusCode != 200 {
		panic(fmt.Sprint(r.StatusCode, string(raw)))
	}
	check(json.Unmarshal(raw, out))
	return us
}

// Classify by request start. Poll only for the prefilled benchmark so
// neither server has to expose profiling endpoints.
func watch(dir string, active *atomic.Bool, done <-chan struct{}) {
	tick := time.NewTicker(10 * time.Millisecond)
	defer tick.Stop()
	for {
		select {
		case <-done:
			return
		case <-tick.C:
			entries, err := os.ReadDir(dir)
			check(err)
			copying := false
			for _, entry := range entries {
				if strings.HasSuffix(entry.Name(), ".snap.tmp") {
					copying = true
					break
				}
			}
			active.Store(copying)
		}
	}
}

func main() {
	url := os.Args[1]
	count, e := strconv.Atoi(os.Args[2])
	check(e)
	reads, e := strconv.Atoi(os.Args[3])
	check(e)
	if reads < 0 {
		final(http.DefaultClient, url, count)
		return
	}
	var copying atomic.Bool
	offset := 0
	var initial Board
	if len(os.Args) == 6 {
		offset, e = strconv.Atoi(os.Args[4])
		check(e)
		initial = final(http.DefaultClient, url, offset)
		done := make(chan struct{})
		defer close(done)
		go watch(os.Args[5], &copying, done)
	}
	var samples [pitches]Sample
	var ready, done sync.WaitGroup
	ready.Add(pitches)
	done.Add(pitches)
	start := make(chan struct{})
	for p := range samples {
		go func(p int) {
			defer done.Done()
			c := &http.Client{Timeout: 30 * time.Second, Transport: &http.Transport{}}
			defer c.CloseIdleConnections()
			var b Board
			request(c, url, nil, &b)
			verify(b)
			for _, n := range b.Latest {
				if n != offset {
					panic("wrong starting sequence")
				}
			}
			s := &samples[p]
			ready.Done()
			<-start
			for n := offset + 1; n <= offset+count; n++ {
				g := fixture(p, n)
				body := fmt.Appendf(nil, `{"pitch":%d,"number":%d,"home":%d,"away":%d,"goals":[%d,%d]}`, p, n, g.Home, g.Away, g.A, g.B)
				var replies []Standing
				active := copying.Load()
				us := request(c, url, body, &replies)
				s.Writes = append(s.Writes, us)
				if active {
					s.CopyWrites = append(s.CopyWrites, us)
				}
				if len(replies) != 2 {
					panic("receipt count")
				}
				for j, k := range []int{g.Home, g.Away} {
					s.Plays[k] = append(s.Plays[k], replies[j].Played)
				}
				for i := 0; i < reads; i++ {
					last := b.Lsn
					b = Board{}
					active := copying.Load()
					us := request(c, url, nil, &b)
					s.Reads = append(s.Reads, us)
					if active {
						s.CopyReads = append(s.CopyReads, us)
					}
					verify(b)
					if b.Latest[p] != n || b.Lsn < last {
						panic("stale read")
					}
				}
			}
		}(p)
	}
	ready.Wait()
	begin := time.Now()
	close(start)
	done.Wait()
	elapsed := time.Since(begin).Seconds()
	b := final(http.DefaultClient, url, offset+count)
	for k, t := range b.Teams {
		var seen []int
		for _, s := range samples {
			seen = append(seen, s.Plays[k]...)
		}
		sort.Ints(seen)
		prior := 0
		if offset > 0 {
			start := initial.Teams[k]
			prior = start.Wins + start.Draws + start.Losses
		}
		if prior+len(seen) != t.Wins+t.Draws+t.Losses {
			panic("wrong receipt total")
		}
		for i, n := range seen {
			if prior+i+1 != n {
				panic("duplicate or missing receipt")
			}
		}
	}
	result := map[string]any{"seconds": elapsed, "lsn": b.Lsn, "keep": b.Keep, "per_pitch": count, "reads_per_match": reads,
		"matches_s": float64(pitches*count) / elapsed, "requests_s": float64(pitches*count*(reads+1)) / elapsed}
	for _, kind := range []string{"read", "write", "copy_read", "copy_write"} {
		var times []int64
		for _, s := range samples {
			switch kind {
			case "read":
				times = append(times, s.Reads...)
			case "write":
				times = append(times, s.Writes...)
			case "copy_read":
				times = append(times, s.CopyReads...)
			case "copy_write":
				times = append(times, s.CopyWrites...)
			}
		}
		if n := len(times); n > 0 {
			sort.Slice(times, func(i, j int) bool { return times[i] < times[j] })
			result[kind] = map[string]any{
				"count": n, "p50_us": times[(n-1)/2], "p99_us": times[(99*n-1)/100],
				"p999_us": times[(999*n-1)/1000], "p9999_us": times[(9999*n-1)/10000],
				"max_us": times[n-1], "over_5ms": n - sort.Search(n, func(i int) bool { return times[i] > 5000 }),
			}
		}
	}
	check(json.NewEncoder(os.Stdout).Encode(result))
}

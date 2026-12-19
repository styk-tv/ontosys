package v1

import common "example.com/x/common"

// Mode is a mode.
// +kubebuilder:validation:Enum=a;b
type Mode string

// Spec is a spec.
type Spec struct {
	// The name of the thing.
	// +kubebuilder:validation:MinLength=1
	Name string `json:"name"`
	// How many replicas.
	// +kubebuilder:validation:Minimum=0
	// +optional
	Replicas *int32 `json:"replicas,omitempty"`
	Tags []string `json:"tags"`
	Mode Mode `json:"mode"`
	Address *Address `json:"address,omitempty"`
	Other *common.Thing `json:"other,omitempty"`
}
